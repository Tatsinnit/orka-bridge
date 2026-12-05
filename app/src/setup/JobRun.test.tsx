import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { act, cleanup, render, screen, waitFor } from '@testing-library/react';
import { StrictMode } from 'react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import JobRun from './JobRun';

const job = {
  id: '12345678-1234-4abc-8def-123456789abc',
  prompt: 'Summarize the release notes',
  phase: 'setup' as const,
};
const outcome = {
  stage: 'run' as const,
  instructions: 'Write a concise release summary.',
  tools: ['web_fetch'],
  answer: 'The release adds jobs and review.',
  used: ['web_fetch'],
  review: null,
  startedAt: 1,
  finishedAt: 2,
  keepToken: null,
  keptDocumentId: null,
};
const base = {
  documentId: job.id,
  busy: null,
  state: 'complete',
  canRun: true,
  canCancel: false,
  canRetryCancellation: false,
  canCheckCancellation: false,
  cancellation: 'none',
  modelConnected: true,
  source: null,
  stage: 'done',
  model: 'gpt-5.6-terra',
  report: null,
  acknowledged: [],
  pending: null,
  error: null,
};
const idle = { ...base, state: 'idle', canRun: true, stage: null };
const running = {
  ...base,
  state: 'running',
  canRun: false,
  canCancel: true,
  stage: 'observe',
  busy: { documentId: job.id, name: 'Your job' },
  job: { ...outcome, finishedAt: null },
};

afterEach(() => {
  cleanup();
  clearMocks();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

test('a checked job can be kept with the editable default and opens the new agent', async () => {
  vi.stubGlobal('isTauri', true);
  const calls: Array<{ command: string; args: unknown }> = [];
  const onKept = vi.fn();
  const token = 'aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee';
  const kept = { ...base, job: { ...outcome, stage: 'review', review: { verdict: 'done', summary: 'The job is done.', gaps: [] }, keepToken: token, keptDocumentId: null } };
  mockIPC((command, args) => {
    calls.push({ command, args });
    if (command === 'agent_run_status') return kept;
    if (command === 'job_keep') return job.id;
    return Promise.reject(Error(`Unexpected ${command}`));
  });

  const user = userEvent.setup();
  render(<JobRun job={job} onDiscard={() => {}} onKept={onKept} />);
  expect(await screen.findByRole('button', { name: 'Keep as an agent' })).toBeTruthy();
  const input = screen.getByRole('textbox', { name: 'Agent name' });
  expect(input).toHaveProperty('value', 'job-12345678');
  await user.clear(input);
  await user.type(input, 'release-summary');
  await user.click(screen.getByRole('button', { name: 'Keep as an agent' }));

  await waitFor(() => expect(onKept).toHaveBeenCalledWith(job.id));
  expect(calls).toContainEqual({
    command: 'job_keep',
    args: { id: job.id, prompt: job.prompt, resultToken: token, name: 'release-summary' },
  });
  expect(screen.queryByRole('button', { name: 'Keep as an agent' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Run again' })).toBeNull();
  expect(screen.getByText(outcome.answer)).toBeTruthy();
});

test('Keep waits for the checked job to release the workspace', async () => {
  vi.stubGlobal('isTauri', true);
  const checked = { ...outcome, stage: 'review', review: { verdict: 'done', summary: 'Done.', gaps: [] }, keepToken: job.id };
  let release!: (value: unknown) => void;
  const released = new Promise(resolve => { release = resolve; });
  const onKept = vi.fn();
  const ipc = vi.fn(command => {
    if (command === 'agent_run_status') return ipc.mock.calls.length === 1
      ? { ...running, canCancel: false, job: checked }
      : released;
    if (command === 'job_keep') return job.id;
    throw Error(`Unexpected ${command}`);
  });
  mockIPC(ipc);

  const user = userEvent.setup();
  render(<JobRun job={job} onDiscard={() => {}} onKept={onKept} />);
  expect(await screen.findByRole('heading', { level: 1, name: 'Done.' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Keep as an agent' })).toBeNull();
  release({ ...base, job: checked });
  await user.click(await screen.findByRole('button', { name: 'Keep as an agent' }));
  await waitFor(() => expect(onKept).toHaveBeenCalledExactlyOnceWith(job.id));
});

test('a late Keep reply preserves the result without leaving the page the user chose', async () => {
  vi.stubGlobal('isTauri', true);
  const onKept = vi.fn();
  let finish!: (id: string) => void;
  const reply = new Promise<string>(resolve => { finish = resolve; });
  const result = { ...base, job: { ...outcome, stage: 'review', review: { verdict: 'done', summary: 'Done.', gaps: [] }, keepToken: job.id } };
  mockIPC(command => command === 'agent_run_status' ? result : command === 'job_keep' ? reply : undefined);
  const page = (active: boolean) => <JobRun job={job} onDiscard={() => {}} onKept={onKept} active={active} />;
  const view = render(page(true));
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Keep as an agent' }));
  view.rerender(page(false));
  await act(async () => { finish(job.id); });
  expect(onKept).not.toHaveBeenCalled();

  view.rerender(page(true));
  expect(onKept).not.toHaveBeenCalled();
  expect(screen.getByText(outcome.answer)).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Open in Designer' }));
  expect(onKept).toHaveBeenCalledExactlyOnceWith(job.id);
});

test.each([true, false])('reopening an already kept job (visible: %s) finds the agent without a job outcome', async active => {
  vi.stubGlobal('isTauri', true);
  const onKept = vi.fn();
  const ipc = vi.fn(command => {
    if (command === 'agent_run_status') return { ...base, report: { verdict: 'passed', cases: [{ id: 'job', question: job.prompt, phase: 'Succeeded', answer: outcome.answer, completedTools: ['web_fetch'], assertions: [{ id: 'check', kind: 'toolCalled', expected: 'web_fetch', verdict: 'passed' }], verdict: 'passed' }] } };
    if (command === 'agent_open') return { documentId: job.id, name: 'release-summary', agent: 'Instructions', tests: 'First test', storage: 'bridge' };
    throw Error(`Unexpected ${command}`);
  });
  mockIPC(ipc);
  render(<JobRun job={job} onDiscard={() => {}} onKept={onKept} active={active} resultSeen />);
  const open = await screen.findByRole('button', { name: 'Open in Designer' });
  if (!active) {
    expect(onKept).not.toHaveBeenCalled();
  } else {
    await waitFor(() => expect(onKept).toHaveBeenCalledExactlyOnceWith(job.id));
  }
  expect(open).toBeTruthy();
  expect(ipc.mock.calls.every(([command]) => command !== 'job_run_start')).toBe(true);
});

test('checking status after a failed read clears recovery when the job was already kept', async () => {
  vi.stubGlobal('isTauri', true);
  let reads = 0;
  const ipc = vi.fn(command => {
    if (command === 'agent_run_status') return ++reads === 1 ? Promise.reject(Error('temporary observation')) : idle;
    if (command === 'agent_open') return { documentId: job.id, name: 'release-summary', agent: 'Instructions', tests: 'First test', storage: 'bridge' };
    throw Error(`Unexpected ${command}`);
  });
  mockIPC(ipc);
  const user = userEvent.setup();
  render(<JobRun job={job} onDiscard={() => {}} resultSeen />);

  expect(await screen.findByRole('region', { name: 'Unknown result' })).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Check job status' }));
  expect(await screen.findByRole('button', { name: 'Open in Designer' })).toBeTruthy();
  expect(screen.queryByRole('region', { name: 'Unknown result' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Check job status' })).toBeNull();
  expect(ipc.mock.calls.map(([command]) => command)).toEqual(['agent_run_status', 'agent_run_status', 'agent_open']);
});

for (const [verdict, heading, status] of [
  ['done', 'Done.', 'The job is done.'],
  ['partly', 'Done in part.', 'The job is partly done.'],
  ['notDone', 'Needs more work.', 'The job is not done.'],
] as const) {
  test(`a reviewed ${verdict} job shows its answer and review without calling itself a test pass`, async () => {
    vi.stubGlobal('isTauri', true);
    const gaps = verdict === 'done' ? [] : ['Add the release date.'];
    mockIPC(command => command === 'agent_run_status'
      ? { ...base, job: { ...outcome, stage: 'review', review: { verdict, summary: status, gaps } } }
      : Promise.reject(Error(`Unexpected ${command}`)));

    render(<JobRun job={job} onDiscard={() => {}} />);

    expect(await screen.findByRole('heading', { level: 1, name: heading })).toBeTruthy();
    expect(screen.getAllByText(status).length).toBeGreaterThan(0);
    expect(screen.getByText(outcome.answer)).toBeTruthy();
    if (gaps.length) expect(screen.getByText(gaps[0])).toBeTruthy();
    expect(screen.queryByText(/tests? passed/i)).toBeNull();
  });
}

for (const [stage, label] of [
  ['draft', 'Drafting the job'],
  ['run', 'Working on the job'],
  ['review', 'Reviewing the answer'],
] as const) {
  test(`a restored ${stage} stage is current without starting a duplicate run`, async () => {
    vi.stubGlobal('isTauri', true);
    let starts = 0;
    mockIPC(command => {
      if (command === 'agent_run_status') return { ...running, job: { ...running.job, stage } };
      if (command === 'job_run_start') { starts++; return running; }
      return Promise.reject(Error(`Unexpected ${command}`));
    });

    render(<JobRun job={job} onDiscard={() => {}} />);

    expect((await screen.findAllByText(label)).length).toBeGreaterThan(0);
    expect(starts).toBe(0);
  });
}

test('an idle saved job is admitted with its exact id and prompt once', async () => {
  vi.stubGlobal('isTauri', true);
  const starts: unknown[] = [];
  let statuses = 0;
  mockIPC((command, args) => {
    if (command === 'agent_run_status') {
      statuses++;
      return statuses === 1 ? idle : running;
    }
    if (command === 'job_run_start') {
      starts.push(args);
      return running;
    }
    return Promise.reject(Error(`Unexpected ${command}`));
  });

  render(<JobRun job={job} onDiscard={() => {}} />);

  await screen.findAllByText('Working on the job');
  expect(starts).toEqual([{ id: job.id, prompt: job.prompt }]);
});

test('a restart never automatically repeats a previously admitted saved job', async () => {
  vi.stubGlobal('isTauri', true);
  localStorage.setItem('bridge.firstJobRunAttempt.v1', job.id);
  let starts = 0;
  mockIPC(command => {
    if (command === 'agent_run_status') return idle;
    if (command === 'job_run_start') { starts++; return running; }
    return Promise.reject(Error(`Unexpected ${command}`));
  });

  render(<JobRun job={job} onDiscard={() => {}} />);

  expect((await screen.findByRole('alert')).textContent).toContain('may already have started this saved job');
  const check = screen.getByRole('button', { name: 'Check job status' });
  expect(starts).toBe(0);
  await userEvent.click(check);
  await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('No active job was found'));
  expect(screen.getByRole('button', { name: 'Start job now' })).toBeTruthy();
  expect(starts).toBe(0);
});

test('unavailable renderer storage requires an explicit start instead of risking a duplicate', async () => {
  vi.stubGlobal('isTauri', true);
  vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new DOMException('Denied', 'SecurityError'); });
  let starts = 0;
  mockIPC(command => {
    if (command === 'agent_run_status') return idle;
    if (command === 'job_run_start') { starts++; return running; }
    return Promise.reject(Error(`Unexpected ${command}`));
  });

  render(<JobRun job={job} onDiscard={() => {}} />);

  expect((await screen.findByRole('alert')).textContent).toContain('cannot remember this automatic start');
  expect(screen.getByRole('button', { name: 'Start job now' })).toBeTruthy();
  expect(starts).toBe(0);
});

test('production Strict Mode replay does not strand the first admission', async () => {
  vi.stubGlobal('isTauri', true);
  let finishStatus!: (value: unknown) => void;
  let starts = 0;
  mockIPC(command => {
    if (command === 'agent_run_status') return starts ? running : new Promise(resolve => { finishStatus = resolve; });
    if (command === 'job_run_start') { starts++; return running; }
    return Promise.reject(Error(`Unexpected ${command}`));
  });

  render(<StrictMode><JobRun job={job} onDiscard={() => {}} /></StrictMode>);
  await waitFor(() => expect(finishStatus).toBeTypeOf('function'));
  finishStatus(idle);

  await screen.findAllByText('Working on the job');
  expect(starts).toBe(1);
});

test('a running observation can settle into a reviewed result', async () => {
  vi.stubGlobal('isTauri', true);
  let reads = 0;
  const done = {
    ...base,
    job: { ...outcome, stage: 'review', review: { verdict: 'done', summary: 'The job is done.', gaps: [] } },
  };
  mockIPC(command => {
    if (command !== 'agent_run_status') return Promise.reject(Error(`Unexpected ${command}`));
    return ++reads === 1 ? running : done;
  });

  render(<JobRun job={job} onDiscard={() => {}} />);

  expect(await screen.findByRole('heading', { level: 1, name: 'Done.' })).toBeTruthy();
  expect(reads).toBeGreaterThanOrEqual(2);
});

test('Stop keeps an already received answer and calls the existing run cancellation', async () => {
  vi.stubGlobal('isTauri', true);
  const stopped = {
    ...base,
    cancellation: 'cancelled',
    job: { ...outcome, finishedAt: 3 },
  };
  const calls: Array<{ command: string; args: unknown }> = [];
  mockIPC((command, args) => {
    calls.push({ command, args });
    if (command === 'agent_run_status') return running;
    if (command === 'agent_run_cancel') return stopped;
    return Promise.reject(Error(`Unexpected ${command}`));
  });

  const user = userEvent.setup();
  render(<JobRun job={job} onDiscard={() => {}} />);
  await screen.findAllByText('Working on the job');
  await user.click(screen.getByRole('button', { name: 'Stop the job' }));

  expect(await screen.findByRole('heading', { level: 1, name: 'Job stopped.' })).toBeTruthy();
  expect(screen.getByText(outcome.answer)).toBeTruthy();
  expect(calls).toContainEqual({ command: 'agent_run_cancel', args: { documentId: job.id } });
});

test.each([
  ['draft', 'Bridge could not prepare instructions and a first check for this job.'],
  ['answer', 'The job finished without an answer to review.'],
  ['review', 'The answer was kept, but Bridge could not review it.'],
] as const)('%s errors are an unknown result, not a test failure', async (error, copy) => {
  vi.stubGlobal('isTauri', true);
  mockIPC(command => command === 'agent_run_status'
    ? { ...base, state: 'unknown', error, stage: 'done', job: outcome }
    : Promise.reject(Error(`Unexpected ${command}`)));

  render(<JobRun job={job} onDiscard={() => {}} />);

  expect(await screen.findByRole('heading', { level: 1, name: 'Result unknown.' })).toBeTruthy();
  expect(screen.getByText(copy)).toBeTruthy();
  expect(screen.getByText(outcome.answer)).toBeTruthy();
  expect(screen.queryByText(/tests? failed|tests? passed/i)).toBeNull();
});

test('an unconfirmed cancellation says work may still be running', async () => {
  vi.stubGlobal('isTauri', true);
  mockIPC(command => command === 'agent_run_status'
    ? { ...base, state: 'unknown', canRetryCancellation: true, canCheckCancellation: true, cancellation: 'unconfirmed', error: null, stage: 'done', job: outcome }
    : Promise.reject(Error(`Unexpected ${command}`)));

  render(<JobRun job={job} onDiscard={() => {}} />);

  expect(await screen.findByRole('heading', { level: 1, name: 'Result unknown.' })).toBeTruthy();
  expect(screen.getByText('Cancellation was not confirmed. The job worker may still be running.')).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Run again' })).toBeNull();
  expect(screen.getByRole('button', { name: 'Retry stop' })).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Check stop' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Discard job' })).toBeNull();
});

test('a later status without the job becomes unknown and removes Stop', async () => {
  vi.stubGlobal('isTauri', true);
  let reads = 0;
  mockIPC(command => {
    if (command !== 'agent_run_status') return Promise.reject(Error(`Unexpected ${command}`));
    return ++reads === 1 ? running : idle;
  });

  render(<JobRun job={job} onDiscard={() => {}} />);

  expect(await screen.findByRole('heading', { level: 1, name: 'Result unknown.' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Stop the job' })).toBeNull();
  expect(screen.getByRole('alert').textContent).toContain('no new run was started');
});

test('a lost start reply rechecks native status before it admits another run', async () => {
  vi.stubGlobal('isTauri', true);
  let starts = 0;
  mockIPC((command) => {
    if (command === 'agent_run_status') return starts === 0 ? idle : running;
    if (command === 'job_run_start') {
      starts++;
      return starts === 1 ? Promise.reject(Error('PRIVATE_PATH')) : running;
    }
    return Promise.reject(Error(`Unexpected ${command}`));
  });

  const user = userEvent.setup();
  render(<JobRun job={job} onDiscard={() => {}} />);
  expect((await screen.findByRole('alert')).textContent).toContain('could not confirm the job start');
  expect(screen.queryByRole('button', { name: 'Discard job' })).toBeNull();
  expect(screen.getByRole('button', { name: 'Back to workspace' })).toBeTruthy();
  expect(document.body.textContent).not.toContain('PRIVATE_PATH');
  await user.click(screen.getByRole('button', { name: 'Check job status' }));
  await screen.findAllByText('Working on the job');
  expect(starts).toBe(1);
});

test('discard remains separate from rerunning a terminal job', async () => {
  vi.stubGlobal('isTauri', true);
  const discard = vi.fn();
  mockIPC(command => command === 'agent_run_status' ? { ...base, job: outcome } : Promise.reject(Error(`Unexpected ${command}`)));

  const user = userEvent.setup();
  render(<JobRun job={job} onDiscard={discard} />);
  await screen.findByRole('button', { name: 'Run again' });
  await user.click(screen.getByRole('button', { name: 'Discard job' }));

  expect(discard).toHaveBeenCalledTimes(1);
});

test('a contradictory done review is shown as unknown', async () => {
  vi.stubGlobal('isTauri', true);
  mockIPC(command => command === 'agent_run_status' ? { ...base, job: { ...outcome, stage: 'review', review: { verdict: 'done', summary: 'The job is done.', gaps: ['A date is missing.'] } } } : Promise.reject(Error(`Unexpected ${command}`)));

  render(<JobRun job={job} onDiscard={() => {}} />);

  expect(await screen.findByRole('heading', { level: 1, name: 'Result unknown.' })).toBeTruthy();
  expect(screen.getByText('The review contradicts itself, so Bridge is not showing a reviewed result.')).toBeTruthy();
  expect(screen.queryByRole('heading', { name: 'Done.' })).toBeNull();
});

test('a contradictory done review does not count as the job result and takes back a remembered one', async () => {
  vi.stubGlobal('isTauri', true);
  const available = vi.fn(); const invalidated = vi.fn();
  mockIPC(command => command === 'agent_run_status' ? { ...base, job: { ...outcome, stage: 'review', review: { verdict: 'done', summary: 'The job is done.', gaps: ['A date is missing.'] } } } : Promise.reject(Error(`Unexpected ${command}`)));

  render(<JobRun job={job} onDiscard={() => {}} resultSeen onResultAvailable={available} onResultInvalidated={invalidated} />);

  await screen.findByRole('heading', { level: 1, name: 'Result unknown.' });
  await waitFor(() => expect(invalidated).toHaveBeenCalled());
  expect(available).not.toHaveBeenCalled();
});

test('a rerun whose start is lost takes back the earlier result', async () => {
  vi.stubGlobal('isTauri', true);
  const available = vi.fn(); const invalidated = vi.fn();
  mockIPC(command => {
    if (command === 'agent_run_status') return { ...base, job: { ...outcome, stage: 'review', review: { verdict: 'done', summary: 'The job is done.', gaps: [] } } };
    if (command === 'job_run_start') return Promise.reject(Error('lost reply'));
    return Promise.reject(Error(`Unexpected ${command}`));
  });

  const user = userEvent.setup();
  render(<JobRun job={job} onDiscard={() => {}} onResultAvailable={available} onResultInvalidated={invalidated} />);
  await screen.findByRole('heading', { level: 1, name: 'Done.' });
  await waitFor(() => expect(available).toHaveBeenCalled());
  expect(invalidated).not.toHaveBeenCalled();
  await user.click(screen.getByRole('button', { name: 'Run again' }));
  expect((await screen.findByRole('alert')).textContent).toContain('could not confirm the job start');
  expect(screen.getByRole('heading', { level: 1, name: 'Result unknown.' })).toBeTruthy();
  await waitFor(() => expect(invalidated).toHaveBeenCalled());
});

test("a relaunch's unreadable first status keeps the remembered result", async () => {
  vi.stubGlobal('isTauri', true);
  const invalidated = vi.fn();
  mockIPC(command => command === 'agent_run_status' ? Promise.reject(Error('unreadable')) : Promise.reject(Error(`Unexpected ${command}`)));

  render(<JobRun job={job} onDiscard={() => {}} resultSeen onResultInvalidated={invalidated} />);

  await screen.findByRole('heading', { level: 1, name: 'Result unknown.' });
  expect(screen.getByRole('button', { name: 'Check job status' })).toBeTruthy();
  expect(invalidated).not.toHaveBeenCalled();
});

test('a model failure returns to AI controls instead of retrying a rejected run', async () => {
  vi.stubGlobal('isTauri', true);
  const manage = vi.fn();
  mockIPC(command => command === 'agent_run_status'
    ? { ...base, error: 'model', modelConnected: false, canRun: true, job: outcome }
    : Promise.reject(Error(`Unexpected ${command}`)));

  const user = userEvent.setup();
  render(<JobRun job={job} onDiscard={() => {}} onManageConnection={manage} />);
  await screen.findByRole('heading', { level: 1, name: 'Result unknown.' });
  expect(screen.queryByRole('button', { name: 'Run again' })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Reconnect the AI' }));
  expect(manage).toHaveBeenCalledTimes(1);
});

test('a recovered model connection can rerun a historical model failure', async () => {
  vi.stubGlobal('isTauri', true);
  mockIPC(command => command === 'agent_run_status'
    ? { ...base, error: 'model', modelConnected: true, canRun: true, job: outcome }
    : Promise.reject(Error(`Unexpected ${command}`)));

  render(<JobRun job={job} onDiscard={() => {}} />);

  expect(await screen.findByRole('button', { name: 'Run again' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Reconnect the AI' })).toBeNull();
});

test('a delayed Stop reply cannot rewind a newer terminal observation', async () => {
  vi.stubGlobal('isTauri', true);
  let finishStop!: (value: unknown) => void;
  let finishPoll!: (value: unknown) => void;
  let reads = 0;
  const stopped = { ...base, cancellation: 'cancelled', job: { ...outcome, finishedAt: 3 } };
  mockIPC(command => {
    if (command === 'agent_run_status') {
      reads++;
      if (reads === 1) return running;
      if (reads === 2) return new Promise(resolve => { finishPoll = resolve; });
      return stopped;
    }
    if (command === 'agent_run_cancel') return new Promise(resolve => { finishStop = resolve; });
    return Promise.reject(Error(`Unexpected ${command}`));
  });

  const user = userEvent.setup();
  render(<JobRun job={job} onDiscard={() => {}} />);
  await screen.findAllByText('Working on the job');
  await waitFor(() => expect(finishPoll).toBeTypeOf('function'));
  await user.click(screen.getByRole('button', { name: 'Stop the job' }));
  await waitFor(() => expect(finishStop).toBeTypeOf('function'));
  finishPoll(stopped);
  finishStop(running);

  expect(await screen.findByRole('heading', { level: 1, name: 'Job stopped.' }, { timeout: 2000 })).toBeTruthy();
  expect(screen.queryByText('Working on the job')).toBeNull();
});

test('discard is blocked until initial job status is known', async () => {
  vi.stubGlobal('isTauri', true);
  let finishStatus!: (value: unknown) => void;
  mockIPC(command => command === 'agent_run_status' ? new Promise(resolve => { finishStatus = resolve; }) : Promise.reject(Error(`Unexpected ${command}`)));

  render(<JobRun job={job} onDiscard={() => {}} />);
  await waitFor(() => expect(finishStatus).toBeTypeOf('function'));
  expect(screen.queryByRole('button', { name: 'Discard job' })).toBeNull();
  finishStatus({ ...base, state: 'idle', stage: null });
});

test('native cancelling state is shown as stopping, not as ordinary job progress', async () => {
  vi.stubGlobal('isTauri', true);
  const cancelling = { ...running, state: 'running', stage: 'cancel', cancellation: 'cancelling', canCancel: false, job: { ...outcome, finishedAt: null } };
  mockIPC(command => command === 'agent_run_status' ? cancelling : Promise.reject(Error(`Unexpected ${command}`)));

  render(<JobRun job={job} onDiscard={() => {}} />);

  expect((await screen.findAllByText('Stopping the job')).length).toBeGreaterThan(0);
  expect(screen.getByRole('button', { name: 'Stopping…' }).matches(':disabled')).toBe(true);
});

test('automatic admission waits through native contention instead of stranding the saved job', async () => {
  vi.stubGlobal('isTauri', true);
  let reads = 0;
  let starts = 0;
  const busy = { ...idle, canRun: false, busy: { documentId: '22345678-1234-4abc-8def-123456789abc', name: 'another-run' } };
  mockIPC(command => {
    if (command === 'agent_run_status') return starts ? running : ++reads < 2 ? busy : idle;
    if (command === 'job_run_start') { starts++; return running; }
    return Promise.reject(Error(`Unexpected ${command}`));
  });

  render(<JobRun job={job} onDiscard={() => {}} />);

  await waitFor(() => expect(starts).toBe(1), { timeout: 2000 });
  expect((await screen.findAllByText('Working on the job')).length).toBeGreaterThan(0);
});

test('an idle denial clears the automatic marker and retries after admission is free', async () => {
  vi.stubGlobal('isTauri', true);
  let starts = 0;
  mockIPC(command => {
    if (command === 'agent_run_status') return starts >= 2 ? running : idle;
    if (command === 'job_run_start') { starts++; return starts === 1 ? idle : running; }
    return Promise.reject(Error(`Unexpected ${command}`));
  });

  render(<JobRun job={job} onDiscard={() => {}} />);

  await waitFor(() => expect(starts).toBe(2), { timeout: 2000 });
  expect(localStorage.getItem('bridge.firstJobRunAttempt.v1')).toBe(job.id);
  expect((await screen.findAllByText('Working on the job')).length).toBeGreaterThan(0);
});

test('a pre-existing attempt marker is never bypassed while the workspace is busy', async () => {
  vi.stubGlobal('isTauri', true);
  localStorage.setItem('bridge.firstJobRunAttempt.v1', job.id);
  let reads = 0;
  let starts = 0;
  const busy = { ...idle, canRun: false, busy: { documentId: '22345678-1234-4abc-8def-123456789abc', name: 'another-run' } };
  mockIPC(command => {
    if (command === 'agent_run_status') return ++reads < 2 ? busy : idle;
    if (command === 'job_run_start') { starts++; return running; }
    return Promise.reject(Error(`Unexpected ${command}`));
  });

  render(<JobRun job={job} onDiscard={() => {}} />);

  await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('may already have started'));
  expect(starts).toBe(0);
  expect(screen.queryByRole('button', { name: 'Start job now' })).toBeNull();
});

test.each([
  ['poll', 'review'], ['first load', 'review'], ['poll', 'cancellation'], ['first load', 'cancellation'],
] as const)('a still-owned %s %s keeps polling for the released result', async (path, kind) => {
  vi.stubGlobal('isTauri', true);
  const review = { verdict: 'done', summary: 'The job is done.', gaps: [] } as const;
  const intermediate = kind === 'review'
    ? { ...running, canCancel: false, job: { ...outcome, stage: 'review', finishedAt: 3, review } }
    : { ...running, cancellation: 'cancelled', canCancel: false, job: { ...outcome, answer: null, finishedAt: 3 } };
  const released = { ...base, ...(kind === 'cancellation' ? { cancellation: 'cancelled' } : {}), job: kind === 'review' ? intermediate.job : { ...outcome, finishedAt: 3 } };
  let finishRelease!: (value: unknown) => void;
  let reads = 0;
  mockIPC(command => {
    if (command !== 'agent_run_status') return Promise.reject(Error(`Unexpected ${command}`));
    reads++;
    if (path === 'poll' && reads === 1) return running;
    if (path === 'poll' && reads === 2 || path === 'first load' && reads === 1) return intermediate;
    return new Promise(resolve => { finishRelease = resolve; });
  });

  render(<JobRun job={job} onDiscard={() => {}} />);

  expect(await screen.findByRole('heading', { level: 1, name: kind === 'review' ? 'Done.' : 'Job stopped.' })).toBeTruthy();
  await waitFor(() => expect(finishRelease).toBeTypeOf('function'));
  expect(screen.queryByRole('button', { name: 'Check job status' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Back to workspace' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Discard job' })).toBeNull();
  finishRelease(released);
  expect(await screen.findByText(outcome.answer)).toBeTruthy();
  expect(await screen.findByRole('button', { name: 'Run again' })).toBeTruthy();
});

test('an unreadable poll removes stale Running and offers a status check', async () => {
  vi.stubGlobal('isTauri', true);
  let reads = 0;
  mockIPC(command => {
    if (command !== 'agent_run_status') return Promise.reject(Error(`Unexpected ${command}`));
    return ++reads === 1 ? running : reads === 2 ? Promise.reject(Error('temporary observation')) : running;
  });

  render(<JobRun job={job} onDiscard={() => {}} />);
  expect((await screen.findByRole('alert')).textContent).toContain('Run information is not supported');
  expect(await screen.findByRole('heading', { name: 'Result unknown.' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Stop the job' })).toBeNull();
  expect(screen.getByRole('button', { name: 'Check job status' })).toBeTruthy();
});

test('a failed Stop keeps the last answer as unverified without retaining Stop authority', async () => {
  vi.stubGlobal('isTauri', true);
  mockIPC(command => command === 'agent_run_status' ? running : Promise.reject(Error('PRIVATE_PATH')));

  const user = userEvent.setup();
  render(<JobRun job={job} onDiscard={() => {}} />);
  await screen.findAllByText('Working on the job');
  await user.click(screen.getByRole('button', { name: 'Stop the job' }));

  await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('Run information is not supported by this build.'));
  expect(screen.queryByRole('button', { name: 'Stop the job' })).toBeNull();
  expect(screen.getByRole('button', { name: 'Check job status' })).toBeTruthy();
  expect(screen.getByText('Last answer received, result unknown')).toBeTruthy();
  expect(screen.getByText(outcome.answer)).toBeTruthy();
  expect(document.body.textContent).not.toContain('PRIVATE_PATH');
});
