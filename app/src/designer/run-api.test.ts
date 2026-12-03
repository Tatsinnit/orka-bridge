import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { afterEach, expect, test, vi } from 'vitest';
import { SAMPLE_DOCUMENT_ID } from './agent-api';
import { isRunSnapshot, jobRunStart, runCall } from './run-api';
afterEach(() => { clearMocks(); vi.unstubAllGlobals(); });
const base = { state: 'complete', canRun: true, report: { verdict: 'passed', cases: [{ id: 'one', question: 'What is the answer?', phase: 'Succeeded', answer: '42', completedTools: [], verdict: 'passed', assertions: [{ id: 'answer', kind: 'contains', expected: '42', verdict: 'passed' }] }] }, acknowledged: [], pending: null, error: null };
test('only automatic first-test admission opts into the bundled-source check', async () => {
  vi.stubGlobal('isTauri', true);
  const ipc = vi.fn(() => ({ ...base, documentId: SAMPLE_DOCUMENT_ID, busy: null }));
  mockIPC(ipc);
  expect((await runCall('agent_run')).ok).toBe(true);
  expect((await runCall('agent_run', SAMPLE_DOCUMENT_ID, true)).ok).toBe(true);
  expect(ipc.mock.calls).toEqual([
    ['agent_run', { documentId: SAMPLE_DOCUMENT_ID }],
    ['agent_run', { documentId: SAMPLE_DOCUMENT_ID, bundledExample: true }],
  ]);
});
test('optional native attempt correlation is validated without breaking older snapshots', () => {
  expect(isRunSnapshot({ ...base, attemptId: SAMPLE_DOCUMENT_ID })).toBe(true);
  expect(isRunSnapshot({ ...base, attemptId: null })).toBe(true);
  expect(isRunSnapshot({ ...base, attemptId: 'not-an-attempt' })).toBe(false);
  expect(isRunSnapshot(base)).toBe(true);
});
test('optional title metadata cannot hide valid run evidence and older reports remain readable', () => {
  const withTitle = (title: unknown) => ({ ...base, report: { ...base.report, cases: [{ ...base.report.cases[0], title }] } });
  expect(isRunSnapshot(withTitle('Says the answer'))).toBe(true);
  for (const title of ['', 'a\nline', '🙂'.repeat(161), 'gh' + 'p_' + 'A'.repeat(30)]) expect(isRunSnapshot(withTitle(title))).toBe(true);
  for (const title of [null, 42, 'a'.repeat(1048577)]) expect(isRunSnapshot(withTitle(title))).toBe(false);
  expect(isRunSnapshot(base)).toBe(true);
});
test('frozen evidence contract accepts long valid source fields and optional local stages', () => {
  expect(isRunSnapshot(base)).toBe(true); // Send reuses this six-key adapter.
  expect(isRunSnapshot({ ...base, stage: 'done', model: 'model' })).toBe(true);
  expect(isRunSnapshot({ ...base, stage: 'done', model: 'm'.repeat(1048576) })).toBe(true);
  expect(isRunSnapshot({ ...base, stage: 'done', model: 'm'.repeat(1048577) })).toBe(false);
  expect(isRunSnapshot({ ...base, report: { ...base.report, cases: [{ ...base.report.cases[0], question: 'q'.repeat(1048576), assertions: [{ ...base.report.cases[0].assertions[0], expected: 'e'.repeat(1048576) }] }] } })).toBe(true);
});
test('job outcome metadata is validated before the run screen renders model text', () => {
  const job = { stage: 'review', instructions: 'Return a concise summary.', tools: ['web_fetch'], answer: 'Kept answer', used: ['web_fetch'], review: { verdict: 'done', summary: 'The answer did the job.', gaps: [] }, startedAt: 1, finishedAt: 2 };
  expect(isRunSnapshot({ ...base, state: 'complete', report: null, error: null, cancellation: 'none', job })).toBe(true);
  expect(isRunSnapshot({ ...base, state: 'complete', report: null, error: null, cancellation: 'none', job: { ...job, review: { ...job.review, gaps: ['Date missing'] } } })).toBe(true);
  expect(isRunSnapshot({ ...base, state: 'running', canRun: false, report: null, error: null, cancellation: 'none', stage: 'observe', canCancel: false, documentId: SAMPLE_DOCUMENT_ID, busy: { documentId: SAMPLE_DOCUMENT_ID, name: 'Your job' }, job })).toBe(true);
  expect(isRunSnapshot({ ...base, state: 'running', canRun: false, report: null, error: null, cancellation: 'none', stage: 'observe', canCancel: true, documentId: SAMPLE_DOCUMENT_ID, busy: { documentId: SAMPLE_DOCUMENT_ID, name: 'Your job' }, job })).toBe(false);
  expect(isRunSnapshot({ ...base, state: 'running', canRun: false, report: null, error: null, cancellation: 'cancelled', stage: 'observe', canCancel: false, documentId: SAMPLE_DOCUMENT_ID, busy: { documentId: SAMPLE_DOCUMENT_ID, name: 'Your job' }, job: { ...job, stage: 'run', review: null } })).toBe(true);
  expect(isRunSnapshot({ ...base, state: 'complete', canCancel: true, report: null, error: null, cancellation: 'none', job })).toBe(false);
  expect(isRunSnapshot({ ...base, state: 'complete', report: null, error: null, cancellation: 'none', job: { ...job, startedAt: 2, finishedAt: 1 } })).toBe(true);
  expect(isRunSnapshot({ ...base, state: 'complete', report: null, error: null, cancellation: 'none', job: { ...job, stage: 'private-stage' } })).toBe(false);
  expect(isRunSnapshot({ ...base, state: 'complete', report: null, error: null, cancellation: 'none', job: { ...job, review: { ...job.review, verdict: 'passed' } } })).toBe(false);
  expect(isRunSnapshot({ ...base, state: 'complete', report: null, error: 'review', job: { ...job, review: null, finishedAt: 2 } })).toBe(true);
});

test('job snapshots fail closed on malformed stages, evidence and the job display name', () => {
  const job = { stage: 'run', instructions: 'Use the page.', tools: ['web_fetch'], answer: 'Answer', used: ['web_fetch'], review: null, startedAt: 1, finishedAt: 2 };
  const snapshot = { ...base, state: 'complete', report: null, error: null, documentId: SAMPLE_DOCUMENT_ID, busy: null, job };
  expect(isRunSnapshot(snapshot)).toBe(true);
  expect(isRunSnapshot({ ...snapshot, job: { ...job, answer: 'Pairing 👩‍💻 review.' } })).toBe(true);
  expect(isRunSnapshot({ ...snapshot, job: { ...job, answer: `Safe ${'\u202e'}Text` } })).toBe(true);
  const invalidJobs = [
    { ...job, stage: 'submit' },
    { ...job, instructions: '' },
    { ...job, tools: ['shell'] },
    { ...job, used: ['shell', ...Array(6000).fill('web_fetch')] },
    { ...job, answer: 'x'.repeat(1048577) },
    { ...job, startedAt: -1 },
    { ...job, finishedAt: 1.5 },
    { ...job, extra: 'private' },
    { ...job, review: { verdict: 'passed', summary: 'Passed', gaps: [] } },
    { ...job, review: { verdict: 'done', summary: '', gaps: [] } },
    { ...job, review: { verdict: 'partly', summary: 'Partly', gaps: Array(6).fill('Missing') } },
    { ...job, review: { verdict: 'partly', summary: 'é'.repeat(500), gaps: [] } },
    { ...job, answer: '\u200b\ufe0f' },
  ];
  for (const invalid of invalidJobs) expect(isRunSnapshot({ ...snapshot, job: invalid })).toBe(false);
  expect(isRunSnapshot({ ...snapshot, state: 'running', canRun: false, stage: 'observe', busy: { documentId: SAMPLE_DOCUMENT_ID, name: 'Your job' } })).toBe(true);
  expect(isRunSnapshot({ ...snapshot, canRun: false, busy: { documentId: '12345678-1234-4abc-8def-123456789abc', name: 'lowercase-agent-name' } })).toBe(true);
  expect(isRunSnapshot({ ...snapshot, canRun: false, busy: { documentId: SAMPLE_DOCUMENT_ID, name: 'Someone private' } })).toBe(false);
  expect(isRunSnapshot({ ...snapshot, state: 'unknown', error: 'review', cancellation: 'unconfirmed', canRun: true, job: { ...job, answer: null, finishedAt: null, review: { verdict: 'done', summary: 'Done', gaps: [] } } })).toBe(false);
  expect(isRunSnapshot({ ...snapshot, job: { ...job, review: { verdict: 'done', summary: '   ', gaps: [] } } })).toBe(false);
  expect(isRunSnapshot({ ...snapshot, state: 'idle', job })).toBe(false);
  expect(isRunSnapshot({ ...base, documentId: SAMPLE_DOCUMENT_ID, busy: { documentId: '12345678-1234-4abc-8def-123456789abc', name: 'Your job' }, state: 'idle', canRun: false, report: null })).toBe(true);
});

test('native cancellation metadata does not make ordinary Run snapshots unreadable', () => {
  const metadata = { canCancel: false, canRetryCancellation: false, canCheckCancellation: false, cancellation: 'none' };
  expect(isRunSnapshot({ ...base, ...metadata })).toBe(true);
  expect(isRunSnapshot({ ...base, ...metadata, state: 'running', canRun: false, stage: 'cancel', cancellation: 'cancelling' })).toBe(true);
  for (const key of ['canCancel', 'canRetryCancellation', 'canCheckCancellation']) {
    expect(isRunSnapshot({ ...base, ...metadata, [key]: 'yes' })).toBe(false);
  }
  expect(isRunSnapshot({ ...base, ...metadata, cancellation: 'untrusted' })).toBe(false);
});
test('shared cancelled results remain readable without fabricating failed assertions', () => {
  const cancelled = { ...base.report.cases[0], phase: 'Cancelled', verdict: 'cancelled', assertions: [] };
  expect(isRunSnapshot({ ...base, report: { verdict: 'cancelled', cases: [cancelled] } })).toBe(true);
  expect(isRunSnapshot({ ...base, report: { verdict: 'cancelled', cases: [{ ...cancelled, phase: 'Succeeded' }] } })).toBe(false);
  expect(isRunSnapshot({ ...base, report: { verdict: 'passed', cases: [{ ...base.report.cases[0], assertions: [] }] } })).toBe(false);
  expect(isRunSnapshot({ ...base, cancellation: 'beforeStart', report: { verdict: 'cancelled', cases: [] } })).toBe(true);
  expect(isRunSnapshot({ ...base, cancellation: 'unconfirmed', report: { verdict: 'unknown', cases: [] } })).toBe(true);
  expect(isRunSnapshot({ ...base, report: { verdict: 'passed', cases: [] } })).toBe(false);
});
test('an active cancellation recheck can retain an empty unknown report', () => {
  const recovering = { ...base, state: 'running', canRun: false, cancellation: 'cancelling', report: { verdict: 'unknown', cases: [] } };
  expect(isRunSnapshot(recovering)).toBe(true);
  expect(isRunSnapshot({ ...recovering, report: { verdict: 'cancelled', cases: [] } })).toBe(true);
  expect(isRunSnapshot({ ...recovering, state: 'complete', report: { verdict: 'cancelled', cases: [] } })).toBe(false);
  expect(isRunSnapshot({ ...recovering, state: 'complete' })).toBe(false);
  expect(isRunSnapshot({ ...recovering, cancellation: 'none' })).toBe(false);
});
test('missing or malformed evidence and impossible local stages fail closed', () => {
  for (const question of [undefined, null, 2, '', 'q'.repeat(1048577)]) {
    expect(isRunSnapshot({ ...base, report: { ...base.report, cases: [{ ...base.report.cases[0], question }] } })).toBe(false);
  }
  for (const expected of [undefined, null, 2, '', 'e'.repeat(1048577)]) {
    expect(isRunSnapshot({ ...base, report: { ...base.report, cases: [{ ...base.report.cases[0], assertions: [{ ...base.report.cases[0].assertions[0], expected }] }] } })).toBe(false);
  }
  expect(isRunSnapshot({ ...base, stage: 'observe' })).toBe(false);
  expect(isRunSnapshot({ ...base, stage: null })).toBe(false);
  expect(isRunSnapshot({ ...base, stage: 'private-stage' })).toBe(false);
  expect(isRunSnapshot({ ...base, model: 4 })).toBe(false);
});

// Shapes from the native job tests: the job's result is only in `job`, never a stage report, beside the cancellation
// fields native sends in every snapshot.
const jobId = '5f0c2a1e-7b3d-4c8e-9a61-2d4f8b0e6c13';
const outcome = { stage: 'review', instructions: 'Fetch the page and reply with its title only.', tools: ['web_fetch'], answer: 'The title is Example Domain.', used: ['web_fetch'], review: { verdict: 'done', summary: 'It gives the page title.', gaps: [] }, startedAt: 1, finishedAt: 2 };
const job = { documentId: jobId, busy: null, state: 'complete', stage: 'done', canRun: true, canCancel: false, canRetryCancellation: false, canCheckCancellation: false, cancellation: 'none', modelConnected: true, source: null, model: 'gpt-5.6-terra', report: null, acknowledged: [], pending: null, error: null, job: outcome };
test('a native job snapshot carries its outcome, never a report, and may end with a job error', () => {
  expect(isRunSnapshot(job)).toBe(true);
  for (const error of ['draft', 'answer', 'review', 'model']) expect(isRunSnapshot({ ...job, error, job: { ...outcome, review: null } })).toBe(true);
  expect(isRunSnapshot({ ...job, report: base.report })).toBe(false);
  for (const change of [{ stage: 'check' }, { tools: ['code_exec'] }, { review: { verdict: 'passed', summary: 'x', gaps: [] } }, { review: { ...outcome.review, gaps: Array(6).fill('gap') } }, { extra: 1 }, { finishedAt: -1 }]) {
    expect(isRunSnapshot({ ...job, job: { ...outcome, ...change } })).toBe(false);
  }
});
test('an agent snapshot stays readable while a job holds the workspace under its fixed name', () => {
  expect(isRunSnapshot({ ...base, canRun: false, busy: { documentId: jobId, name: 'Your job' } })).toBe(true);
  expect(isRunSnapshot({ ...base, canRun: false, busy: { documentId: jobId, name: 'Someone else' } })).toBe(false);
});
test('a job starts with its id and sentence, and native\'s refusals stay off the run screen', async () => {
  vi.stubGlobal('isTauri', true);
  const running = { ...job, state: 'running', stage: 'model', canRun: false, canCancel: true, busy: { documentId: jobId, name: 'Your job' }, job: { ...outcome, stage: 'draft', instructions: null, answer: null, used: [], review: null, finishedAt: null } };
  const ipc = vi.fn((command: string) => command === 'job_run_start' ? running : Promise.reject('diagnostic detail'));
  mockIPC(ipc);
  expect(await jobRunStart(jobId, 'Tell me the title')).toEqual({ ok: true, snapshot: running });
  expect(ipc.mock.calls[0]).toEqual(['job_run_start', { id: jobId, prompt: 'Tell me the title' }]);
  mockIPC(() => Promise.reject('Connect the AI before running the job.'));
  expect(await jobRunStart(jobId, 'Tell me the title')).toEqual({ ok: false, message: 'Bridge could not confirm the job start. Check its status before starting it again.' });
});
