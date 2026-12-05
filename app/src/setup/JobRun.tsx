import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Button } from '../components/Button';
import { Details, StatusIcon, StatusPill, type Status } from '../components/DesignSystem';
import { agentCall } from '../designer/agent-api';
import { jobKeep, jobRunStart, errors, runCall, type RunSnapshot } from '../designer/run-api';
import type { FirstJob } from './first-job';
import './job-run.css';

const stageCopy = { draft: 'Drafting the job', run: 'Working on the job', review: 'Reviewing the answer' } as const;
const verdictCopy = {
  done: ['Done.', 'The job is done.'] as const,
  partly: ['Done in part.', 'The job is partly done.'] as const,
  notDone: ['Needs more work.', 'The job is not done.'] as const,
};

type Action = 'start' | 'cancel' | 'keep';
const attemptPreference = 'bridge.firstJobRunAttempt.v1';
function hasAttempted(id: string) {
  try { return localStorage.getItem(attemptPreference) === id; } catch { return false; }
}
function rememberAttempt(id: string) {
  try { localStorage.setItem(attemptPreference, id); return localStorage.getItem(attemptPreference) === id; } catch { return false; }
}
function forgetAttempt(id: string) {
  try { if (localStorage.getItem(attemptPreference) === id) localStorage.removeItem(attemptPreference); } catch { /* The next check remains conservative. */ }
}
const visibleText = (value: string) => [...value].map(character => {
  const point = character.codePointAt(0)!;
  return point < 32 && point !== 9 && point !== 10 || point >= 127 && point <= 159 || [0x200b, 0x200f, 0x202a, 0x202b, 0x202c, 0x202d, 0x202e, 0x2060, 0x2066, 0x2067, 0x2068, 0x2069, 0xfeff].includes(point) ? '�' : character;
}).join('');
// During the guided first run the title bar holds the three steps, so the page doesn't repeat them; Continue to Bridge
// then moves on from the first run to Home. Outside it, Back to workspace returns to This computer.
// `resultSeen`: this job's run reached a result before, perhaps in an earlier launch; native keeps a result only in memory.
export default function JobRun({ job, onDiscard, onKept = () => {}, onManageConnection = () => {}, onBack = onManageConnection, onResultAvailable = () => {}, onResultInvalidated = () => {}, active = true, guided = false, discarding = false, discardError, resultSeen = false }: { job: FirstJob; onDiscard: () => void; onKept?: (documentId: string) => void; onManageConnection?: () => void; onBack?: () => void; onResultAvailable?: () => void; onResultInvalidated?: () => void; active?: boolean; guided?: boolean; discarding?: boolean; discardError?: string; resultSeen?: boolean }) {
  const [snapshot, setSnapshot] = useState<RunSnapshot>();
  const [keptAnswer, setKeptAnswer] = useState<string>();
  const [keptId, setKeptId] = useState<string>();
  const [message, setMessage] = useState<string>();
  const [action, setAction] = useState<Action>();
  const [recheckStart, setRecheckStart] = useState(false);
  const [manualStartAvailable, setManualStartAvailable] = useState(false);
  const [waitingToStart, setWaitingToStart] = useState(false);
  const [statusLost, setStatusLost] = useState(false);
  const [keepName, setKeepName] = useState(`job-${job.id.replaceAll('-', '').slice(0, 8)}`);
  const initialized = useRef(false);
  const mounted = useRef(true);
  const polling = useRef(false);
  const pollSequence = useRef(0);
  const pollError = useRef(false);
  const actionError = useRef(false);
  const mutation = useRef<Action | undefined>(undefined);
  const epoch = useRef(0);
  const keptNotified = useRef<string | undefined>(undefined);
  // This launch has read the job itself or started it again, so what it shows replaces a remembered result.
  const freshResult = useRef(false);
  const heading = useRef<HTMLHeadingElement>(null);
  const outcome = snapshot?.job;
  const kept = keptId ?? outcome?.keptDocumentId;
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
  useEffect(() => {
    if (active && (!document.activeElement || !heading.current?.closest('.job-run-screen')?.contains(document.activeElement))) heading.current?.focus();
  }, [active]);

  async function admit(recheck: boolean, automatic = false) {
    if (mutation.current || kept || discarding) return;
    mutation.current = 'start';
    const request = ++epoch.current;
    setAction('start'); setMessage(undefined); setManualStartAvailable(false); setWaitingToStart(false); pollError.current = false; actionError.current = false;
    let start = true;
    if (recheck) {
      const observed = await runCall('agent_run_status', job.id);
      if (!mounted.current || request !== epoch.current) return;
      // Keep promotes this ID to an ordinary document; its job outcome may no longer exist.
      const saved = observed.ok && !observed.snapshot.job
        ? await agentCall('agent_open', undefined, job.id).catch(() => undefined) : undefined;
      if (!mounted.current || request !== epoch.current) return;
      if (saved?.documentId && saved.storage === 'bridge') {
        setSnapshot(undefined); setStatusLost(false); setRecheckStart(false);
        setKeptId(saved.documentId); start = false;
      } else if (observed.ok && observed.snapshot.job) {
        if (observed.snapshot.state === 'running' || !observed.snapshot.job.review && observed.snapshot.cancellation !== 'cancelled' && observed.snapshot.cancellation !== 'beforeStart') onResultInvalidated();
        setSnapshot(observed.snapshot); setStatusLost(false); setRecheckStart(false); start = false;
      } else if (observed.ok && observed.snapshot.state === 'idle' && !observed.snapshot.busy && observed.snapshot.canRun && observed.snapshot.modelConnected === true && !automatic) {
        setSnapshot(undefined); setMessage('No active job was found. Start it now only if you want a new run.');
        setStatusLost(true); setRecheckStart(true); setManualStartAvailable(true); start = false;
      } else if (observed.ok && automatic && observed.snapshot.modelConnected !== true) {
        setSnapshot(observed.snapshot); setMessage('Reconnect the AI before starting this job.'); setWaitingToStart(false); setStatusLost(true); setRecheckStart(true); start = false;
      } else if (observed.ok && automatic && (observed.snapshot.busy || !observed.snapshot.canRun || observed.snapshot.error !== null)) {
        setSnapshot(undefined); setMessage('Waiting for the workspace to become free. Your job has not started yet.');
        setWaitingToStart(true); setStatusLost(false); setRecheckStart(false); start = false;
      } else if (observed.ok && observed.snapshot.modelConnected !== true) {
        setSnapshot(observed.snapshot); setMessage('Reconnect the AI before starting this job.'); setStatusLost(true); setRecheckStart(true); start = false;
      } else if (!observed.ok || observed.snapshot.state !== 'idle' || observed.snapshot.busy || !observed.snapshot.canRun || observed.snapshot.error !== null) {
        setSnapshot(undefined); setMessage(observed.ok ? 'The job is not available to start yet. Check again when the workspace is free.' : observed.message);
        setStatusLost(true); setRecheckStart(true); start = false;
      }
    }
    if (start && automatic && recheck && hasAttempted(job.id)) {
      // A result reached before is gone once Bridge has quit: say so, rather than suggest the job may still be running.
      if (resultSeen) { setMessage("This job's earlier result is no longer available. Start the job again for a new result."); setManualStartAvailable(true); }
      else { setMessage('Bridge may already have started this saved job. Check its status before starting it again.'); setRecheckStart(true); }
      start = false;
    }
    if (start && automatic && !rememberAttempt(job.id)) {
      setMessage('Bridge cannot remember this automatic start. Start it now only when you are ready.');
      setStatusLost(true); setManualStartAvailable(true); setRecheckStart(false);
      start = false;
    }
    if (start) {
      if (!automatic) rememberAttempt(job.id);
      freshResult.current = true;
      const result = await jobRunStart(job.id, job.prompt);
      if (!mounted.current || request !== epoch.current) return;
      if (result.ok) { onResultInvalidated(); setKeptAnswer(undefined); setSnapshot(result.snapshot); setStatusLost(false); setRecheckStart(false); setManualStartAvailable(false); }
      else if (automatic && result.unadmitted) { forgetAttempt(job.id); setSnapshot(undefined); setStatusLost(false); setMessage('Waiting for the workspace to become free. Your job has not started yet.'); setWaitingToStart(true); setRecheckStart(false); }
      else { actionError.current = true; setSnapshot(undefined); setStatusLost(true); setMessage(result.message); setRecheckStart(true); }
    }
    mutation.current = undefined;
    setAction(undefined);
  }
  useEffect(() => {
    if (initialized.current) return;
    initialized.current = true;
    void admit(true, true);
  }, [job.id, job.prompt]);
  useEffect(() => {
    if (!waitingToStart) return;
    let cancelled = false;
    const observe = async () => {
      if (polling.current || mutation.current) return;
      polling.current = true;
      const observation = ++pollSequence.current;
      const request = epoch.current;
      const result = await runCall('agent_run_status', job.id);
      if (observation === pollSequence.current) polling.current = false;
      if (cancelled || !mounted.current || request !== epoch.current || observation !== pollSequence.current) return;
      if (!result.ok) { setWaitingToStart(false); setSnapshot(undefined); setStatusLost(true); setRecheckStart(true); setMessage(result.message); return; }
      if (result.snapshot.job) { setWaitingToStart(false); setSnapshot(result.snapshot); setMessage(undefined); return; }
      if (result.snapshot.modelConnected !== true) { setWaitingToStart(false); setSnapshot(result.snapshot); setStatusLost(true); setRecheckStart(true); setMessage('Reconnect the AI before starting this job.'); return; }
      if (result.snapshot.state === 'idle' && !result.snapshot.busy && result.snapshot.canRun && result.snapshot.error === null) {
        if (hasAttempted(job.id)) { setWaitingToStart(false); setStatusLost(true); setRecheckStart(true); setMessage('Bridge may already have started this saved job. Check its status before starting it again.'); }
        else { setWaitingToStart(false); void admit(false, true); }
      }
    };
    void observe();
    const timer = window.setInterval(() => { void observe(); }, 500);
    return () => { cancelled = true; window.clearInterval(timer); };
  }, [waitingToStart, job.id]);
  const snapshotSettled = !!snapshot?.job?.review || snapshot?.cancellation === 'cancelled' || snapshot?.cancellation === 'beforeStart';
  useEffect(() => {
    if (snapshot?.state !== 'running') return;
    let cancelled = false;
    const observe = async () => {
      if (polling.current || mutation.current) return;
      polling.current = true;
      const observation = ++pollSequence.current;
      const request = epoch.current;
      const result = await runCall('agent_run_status', job.id);
      if (observation === pollSequence.current) polling.current = false;
      if (cancelled || !mounted.current || request !== epoch.current || observation !== pollSequence.current) return;
      if (!result.ok) {
        pollError.current = true;
        if (snapshotSettled) { setMessage(result.message); return; }
        setSnapshot(undefined); setStatusLost(true); setRecheckStart(true);
        if (!actionError.current) setMessage(result.message);
        return;
      }
      if (!result.snapshot.job) {
        pollError.current = true; setSnapshot(undefined); setStatusLost(true); setRecheckStart(true);
        if (!actionError.current) setMessage('Bridge could no longer read the saved job status. Result unknown; no new run was started.');
        return;
      }
      setSnapshot(result.snapshot); setStatusLost(false);
      if (result.snapshot.state !== 'running' || result.snapshot.cancellation === 'cancelled' || result.snapshot.cancellation === 'beforeStart' || result.snapshot.job?.review) {
        actionError.current = false; pollError.current = false; setMessage(undefined);
      } else if (!actionError.current && pollError.current) { pollError.current = false; setMessage(undefined); }
    };
    void observe();
    const timer = window.setInterval(() => { void observe(); }, 500);
    return () => { cancelled = true; window.clearInterval(timer); };
  }, [snapshot?.state, snapshotSettled, job.id]);
  async function keepResult() {
    const token = snapshot?.job?.keepToken;
    if (mutation.current || kept || !token || !keepNameValid || discarding) return;
    mutation.current = 'keep';
    setAction('keep'); setMessage(undefined);
    const result = await jobKeep(job.id, job.prompt, token, keepName);
    if (!mounted.current) return;
    if (result.ok) setKeptId(result.documentId);
    else setMessage(result.message);
    mutation.current = undefined;
    setAction(undefined);
  }
  async function cancellation(command: 'agent_run_cancel' | 'agent_run_check_cancellation') {
    if (mutation.current || !(command === 'agent_run_cancel' ? snapshot?.canCancel || snapshot?.canRetryCancellation : snapshot?.canCheckCancellation)) return;
    mutation.current = 'cancel';
    pollSequence.current++;
    polling.current = false;
    const request = ++epoch.current;
    setAction('cancel'); setMessage(undefined); pollError.current = false; actionError.current = false;
    const result = await runCall(command, job.id);
    if (!mounted.current || request !== epoch.current) return;
    if (result.ok && result.snapshot.job) setSnapshot(result.snapshot);
    else { actionError.current = true; setSnapshot(undefined); setStatusLost(true); setRecheckStart(true); setMessage(result.ok ? 'Job status is not supported by this build.' : result.message); }
    mutation.current = undefined;
    setAction(undefined);
  }

  const keepNameValid = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(keepName)
    && !/^(web-reader|con|prn|aux|nul|com[1-9]|lpt[1-9])$/.test(keepName);
  useEffect(() => { if (outcome?.answer) setKeptAnswer(outcome.answer); }, [outcome?.answer]);
  useEffect(() => {
    if (kept && keptNotified.current !== kept) {
      keptNotified.current = kept;
      if (active) onKept(kept);
    }
  }, [kept, active, onKept]);
  const prompt = visibleText(job.prompt);
  const confirmedCancellation = snapshot?.cancellation === 'cancelled' || snapshot?.cancellation === 'beforeStart';
  const settledReview = !!outcome?.review && outcome.finishedAt !== null;
  const cancelling = action === 'cancel' || snapshot?.cancellation === 'cancelling';
  const running = action === 'start' || waitingToStart || cancelling || snapshot?.state === 'running' && !confirmedCancellation && !settledReview;
  const awaitingRelease = snapshot?.state === 'running' && snapshotSettled;
  const terminalKey = snapshot && !running ? `${snapshot.job?.startedAt ?? 0}:${snapshot.state}:${snapshot.cancellation ?? 'none'}:${snapshot.error ?? 'none'}:${outcome?.review?.verdict ?? 'none'}` : undefined;
  const lastTerminal = useRef<string | undefined>(undefined);
  useEffect(() => {
    if (!terminalKey || lastTerminal.current === terminalKey) return;
    lastTerminal.current = terminalKey;
    if (active && (document.activeElement === document.body || !document.activeElement)) heading.current?.focus();
  }, [active, terminalKey]);
  const cancelled = !!snapshot && snapshot.error === null && confirmedCancellation;
  const unconfirmed = snapshot?.cancellation === 'unconfirmed';
  const rawReview = outcome?.review;
  const review = rawReview && !(rawReview.verdict === 'done' && rawReview.gaps.length > 0) ? rawReview : undefined;
  const unknown = statusLost || !!snapshot && !running && !cancelled && !review;
  // The job's result is what this screen shows: a reviewed result or a stopped job counts, and Result unknown takes it
  // back. A remembered result (`resultSeen`) is taken back only by this launch's own read of the job or a new start.
  const shownResult = !running && !statusLost && (!!review || cancelled);
  const observed = !!outcome;
  useEffect(() => {
    if (observed) freshResult.current = true;
    if (shownResult) onResultAvailable();
    else if (unknown && freshResult.current) onResultInvalidated();
  }, [observed, shownResult, unknown, onResultAvailable, onResultInvalidated]);
  useEffect(() => { if (active && (statusLost || action === 'start') && document.activeElement === document.body) heading.current?.focus(); }, [active, action, statusLost]);
  const verdict = review?.verdict;
  const truncated = !!outcome?.answer && new TextEncoder().encode(outcome.answer).length > 16 * 1024;
  const title = running ? prompt : kept && !verdict ? 'Agent kept.' : verdict ? truncated ? ({ done: 'Done for the reviewed part.', partly: 'Partly done in the reviewed part.', notDone: 'Needs more work in the reviewed part.' } as const)[verdict] : verdictCopy[verdict][0] : cancelled ? 'Job stopped.' : unknown ? 'Result unknown.' : prompt;
  const status: Status = running ? 'running' : kept && !verdict ? 'not-started' : verdict === 'done' ? 'passed' : verdict === 'partly' ? 'needs-you' : verdict === 'notDone' ? 'failed' : 'stale';
  const stage = cancelling ? 'Stopping the job' : waitingToStart ? 'Waiting for the workspace' : outcome ? stageCopy[outcome.stage] : action === 'start' ? 'Starting the job' : 'Reading job status';
  const stageIndex = outcome?.stage === 'review' ? 3 : outcome?.stage === 'run' ? 2 : 1;
  const visibleError = message ?? discardError;
  const uncertainTask = snapshot?.error === 'observe' || snapshot?.error === 'submit' || snapshot?.error === 'session';
  // When nothing needs fixing, moving on is the main action and Run again comes second. Any recovery action stays first.
  const keepAvailable = !kept && !!outcome?.keepToken && review?.verdict === 'done' && !running && !awaitingRelease;
  const runAgain = !kept && !!snapshot?.canRun && !recheckStart && !unconfirmed && !uncertainTask && snapshot.modelConnected !== false;
  const leaveShown = !running && !unconfirmed && !awaitingRelease;
  const forward = runAgain && leaveShown && !keepAvailable;
  const leave = <Button type="button" kind={forward ? 'primary' : 'quiet'} disabled={!!action || discarding} onClick={onBack}>{guided ? 'Continue to Bridge' : 'Back to workspace'}</Button>;
  const nextLine = 'Your job is saved on this computer. To see this result again, open Clusters, then This computer.';
  return <section className="job-run-screen">
    <div className="job-run-head">
      <StatusIcon state={status} />
      <div className="job-run-heading">
        <p className="job-run-label">{running ? `Step ${stageIndex} of 3` : 'Your job'}</p>
        <h1 ref={heading} tabIndex={-1} id={active ? 'page-title' : undefined} className={title === prompt ? 'job-run-prompt-title' : undefined}>{title}</h1>
        <p className="sr-only" role="status" aria-live="polite" aria-atomic="true">{!running && (kept || snapshot || statusLost) ? `${title}${review ? ` ${visibleText(review.summary)}` : ''}${review && truncated ? ' The review read only the first 16 KiB of the answer.' : ''}` : ''}</p>
        {!running && <p className="job-prompt">{prompt}</p>}
      </div>
      <div className="job-run-state"><StatusPill state={status}>{kept ? 'Kept' : waitingToStart ? 'Waiting' : running ? 'Running' : verdict ? 'Reviewed' : cancelled ? 'Stopped' : 'Unknown'}</StatusPill>
        {running && !waitingToStart && <Button type="button" kind="secondary" disabled={!!action || cancelling || !snapshot?.canCancel} onClick={() => { void cancellation('agent_run_cancel'); }}>{cancelling ? 'Stopping…' : 'Stop the job'}</Button>}
      </div>
    </div>
    {!guided && <ol className="job-run-steps" aria-label="Job progress">
      {['Set up', 'Connect AI', 'Run your job'].map((name, index) => <li key={name} className={index < 2 || !running && !!snapshot ? 'complete' : 'current'} aria-current={index === 2 ? 'step' : undefined}><b>{name}</b><span>{index < 2 ? 'Ready' : running ? stage : verdict ? truncated ? 'Only the first part was reviewed' : verdictCopy[verdict][1] : cancelled ? 'Stopped' : 'Needs attention'}</span></li>)}
    </ol>}
    {review && <p className="job-review-summary">{visibleText(review.summary)}</p>}
    {running && <div className="job-run-meter" aria-label={stage}><span>{stage}</span><div className="job-run-bar" data-step={stageIndex}><span /></div></div>}
    <div className="job-run-layout">
      <div className="job-run-main">
        {running && <section className="card job-run-card" aria-label="What is happening">
          <p className="job-run-status" role="status">{stage}</p>
          {outcome?.instructions && <p className="muted">An agent is using the instructions Bridge prepared from your job.</p>}
          {outcome?.answer && <div className="job-answer"><span className="section-label">Answer so far</span><p className="reading">{visibleText(outcome.answer)}</p></div>}
        </section>}
        {!running && review && <section className="card job-run-card" aria-label="Job result">
          <span className="section-label">Answer</span>
          {outcome?.answer ? <p className="reading">{visibleText(outcome.answer)}</p> : <p>No answer was available.</p>}
          {truncated && <p className="muted">The review read only the first 16 KiB of this answer.</p>}
          {review.gaps.length > 0 && <div className="job-gaps"><h2>What is still missing</h2><ul>{review.gaps.map((gap, index) => <li key={`${gap}:${index}`}>{visibleText(gap)}</li>)}</ul></div>}
        </section>}
        {keepAvailable && <form className="card job-run-card job-run-keep" onSubmit={event => { event.preventDefault(); void keepResult(); }}>
          <h2>Keep as an agent</h2>
          <p className="muted">Save these checked instructions and first test in Bridge. Nothing is sent to a cluster.</p>
          <label htmlFor="keep-agent-name">Agent name</label>
          <input id="keep-agent-name" value={keepName} onChange={event => setKeepName(event.target.value)} maxLength={63} autoCapitalize="none" autoCorrect="off" spellCheck={false} aria-describedby="keep-agent-name-help" />
          <p id="keep-agent-name-help" className={keepNameValid ? 'muted' : 'job-run-error'}>{keepNameValid ? 'Use 1–63 lowercase letters, digits or hyphens.' : 'Choose 1–63 lowercase letters, digits or hyphens, beginning and ending with a letter or digit.'}</p>
          <div className="workspace-step-actions"><Button type="submit" kind="primary" disabled={!!action || discarding || !keepNameValid}>{action === 'keep' ? 'Keeping…' : 'Keep as an agent'}</Button></div>
        </form>}
        {!running && cancelled && <section className="card job-run-card" aria-label="Stopped job">
          <p>The job worker has stopped. {outcome?.answer ? 'The answer it had already produced is kept below, but it was not reviewed.' : 'Bridge could not confirm whether an answer had arrived.'}</p>
          {outcome?.answer && <p className="reading">{visibleText(outcome.answer)}</p>}
        </section>}
        {!running && unknown && <section className="card job-run-card" aria-label="Unknown result">
          <p>{snapshot?.cancellation === 'unconfirmed' ? 'Cancellation was not confirmed. The job worker may still be running.' : snapshot?.error === 'model' ? snapshot.modelConnected === false ? 'The AI connection ended before the job could finish. Reconnect it, then run the job again.' : 'The AI connection ended before this run could finish. The connection is ready now; run it again when you are ready.' : snapshot?.error ? errors[snapshot.error] : rawReview ? 'The review contradicts itself, so Bridge is not showing a reviewed result.' : 'Bridge could not confirm a reviewed result.'}</p>
          {(outcome?.answer ?? keptAnswer) && <><p className="section-label">Last answer received, result unknown</p><p className="reading">{visibleText((outcome?.answer ?? keptAnswer)!)}</p></>}
        </section>}
        {forward && <p className="muted job-run-next">{nextLine}</p>}
        {!running && <div className="workspace-step-actions job-run-actions">
          {forward && leave}
          {kept && <Button type="button" kind="primary" onClick={() => onKept(kept)}>Open in Designer</Button>}
          {!kept && (recheckStart || uncertainTask || !snapshot && !!visibleError || snapshot && !running && !snapshot.canRun && !awaitingRelease) && <Button type="button" kind="primary" disabled={!!action || discarding} onClick={() => { void admit(true); }}>Check job status</Button>}
          {manualStartAvailable && <Button type="button" kind="primary" disabled={!!action || discarding} onClick={() => { void admit(false); }}>Start job now</Button>}
          {runAgain && <Button type="button" kind={forward ? 'secondary' : 'primary'} disabled={!!action || discarding} onClick={() => { void admit(false); }}>Run again</Button>}
          {snapshot?.modelConnected === false && <Button type="button" kind="primary" disabled={!!action || discarding} onClick={onManageConnection}>Reconnect the AI</Button>}
          {unconfirmed && snapshot?.canRetryCancellation && <Button type="button" kind="primary" disabled={!!action} onClick={() => { void cancellation('agent_run_cancel'); }}>Retry stop</Button>}
          {unconfirmed && snapshot?.canCheckCancellation && <Button type="button" kind="secondary" disabled={!!action} onClick={() => { void cancellation('agent_run_check_cancellation'); }}>Check stop</Button>}
          {unconfirmed && snapshot?.error === 'session' && !snapshot.canRetryCancellation && !snapshot.canCheckCancellation && <Button type="button" kind="secondary" onClick={() => { void invoke('quit_bridge').catch(() => setMessage("Couldn't quit Bridge. Use Quit Bridge from its menu.")); }}>Quit Bridge</Button>}
          {leaveShown && !forward && leave}
          {!unconfirmed && !awaitingRelease && snapshot && !recheckStart && !uncertainTask && <Button type="button" kind="quiet" disabled={!!action || discarding} onClick={onDiscard}>{discarding ? 'Discarding…' : 'Discard job'}</Button>}
        </div>}
        {/* Waiting for the workspace is not a failure, so only failures take the failed colour. */}
        {visibleError && <p role="alert" className={waitingToStart && !discardError ? 'job-run-waiting' : 'job-run-error'}>{visibleError}</p>}
      </div>
      <aside className="job-run-side">
        <section className="job-run-note"><h2>What this run can use</h2><p>Bridge works in a private workspace. The prepared job may use <code>web_fetch</code>, and Stop requests that current work end while keeping any answer already received.</p></section>
        {outcome && <Details hint="Prepared instructions and observed tool use">
          {outcome.instructions && <><h3 className="section-label">Instructions</h3><p className="reading">{visibleText(outcome.instructions)}</p></>}
          <h3 className="section-label">Tools</h3><p>{outcome.tools.length ? outcome.tools.map(tool => <code key={tool}>{visibleText(tool)}</code>) : 'None'}</p>
          {outcome.used.length > 0 && <><h3 className="section-label">Tools observed</h3><p>{outcome.used.map((tool, index) => <span key={`${tool}:${index}`}>{index > 0 && ', '}<code>{visibleText(tool)}</code></span>)}</p></>}
          {snapshot?.model && <p className="muted">Model: <code>{visibleText(snapshot.model)}</code></p>}
        </Details>}
      </aside>
    </div>
    <footer className="job-run-footer"><b>The saved job and its files stay on this computer.</b><span>The connected AI receives the job; its review reads up to the first 16 KiB of the answer.</span></footer>
  </section>;
}
