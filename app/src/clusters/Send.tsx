import { Disclosure } from '../components/Disclosure';
import { Button } from '../components/Button';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { SAMPLE_DOCUMENT_ID, type SourceId, sameSource } from '../designer/agent-api';
import type { RunSnapshot } from '../designer/run-api';
import { modelLabel } from '../designer/model-label';
import type { ClusterFailure, SelectedPlace } from './api';
import { clusterDetails, clusterFailureWords } from './recovery';
import type { SendStart } from './use-send-settlement';
import { type AttemptSummary, type Cancellation, type SendCheck, type SendHistoryDetail, type SendStatus, sendCall, sendErrors, sendHistory, sendHistoryDetail, sendPreflight } from './send-api';
import './clusters.css';
import { Details, Elapsed, GeneratedValue, LongCard, type Status, StatusIcon, StatusPill } from '../components/DesignSystem';
import { changedFiles, resultAnnouncement, TestProgress, TestResults } from '../components/TestResults';

const edge = 8;
/** Non-modal platform popover placed with measured coordinates, so it overlays rather than moves the page. */
function SendWarning({ anchor, test, onFix, onSend, onDismiss }: { anchor: HTMLElement; test: string; onFix: () => void; onSend: () => void; onDismiss: (focusAnchor: boolean) => void }) {
  const popover = useRef<HTMLDivElement>(null);
  const [box, setBox] = useState<{ top: number; left: number; width: number }>();
  useLayoutEffect(() => {
    const element = popover.current;
    element?.showPopover?.();
    const position = () => {
      const rect = anchor.getBoundingClientRect();
      const width = Math.min(340, window.innerWidth - 2 * edge); const height = element?.offsetHeight ?? 0;
      const below = rect.bottom + edge;
      setBox({ width, left: Math.max(edge, Math.min(rect.left, window.innerWidth - width - edge)), top: Math.max(edge, below + height > window.innerHeight - edge ? rect.top - height - edge : below) });
    };
    position(); window.addEventListener('resize', position);
    element?.querySelector<HTMLElement>('[data-initial-focus]')?.focus();
    return () => window.removeEventListener('resize', position);
  }, [anchor]);
  return <div role="dialog" aria-label="Local test failed" ref={popover} popover="auto" className="send-warning" style={box}
    onToggle={event => {
      // Light dismissal: hand focus back unless the user already moved it elsewhere.
      if (event.newState === 'closed') onDismiss(popover.current?.contains(document.activeElement) === true || document.activeElement === document.body);
    }}
    onKeyDown={event => { if (event.key === 'Escape') { event.preventDefault(); onDismiss(true); } }}>
    <p>Local test ‘{test}’ failed. You can still send this agent.</p>
    <div className="workspace-step-actions">
      <Button type="button" kind="primary" data-initial-focus onClick={onFix}>Fix it first</Button>
      <Button type="button" kind="secondary" onClick={onSend}>Send anyway</Button>
    </div>
  </div>;
}
function SendFailureDetails({ failure }: { failure: ClusterFailure }) {
  const [notice, setNotice] = useState('');
  const { step, result } = clusterFailureWords(failure);
  async function copy() {
    try {
      await navigator.clipboard.writeText(clusterDetails(failure, 'Send and run tests'));
      setNotice('Details copied. Private diagnostic text is not included.');
    } catch { setNotice('Details could not be copied.'); }
  }
  return <div className="cluster-error-details">
    <p role="alert">Nothing was sent to the cluster.</p>
    <p>Step: {step}</p><p>Result: {result}</p>
    <Button type="button" kind="secondary" onClick={() => { void copy(); }}>Copy details for help</Button>
    <p role="status">{notice}</p>
  </div>;
}
// Fixed checks are named in words ("Access"); a tool's row is named by its id, so it reads as code.
const toolRow = /^[a-z][a-z0-9_.-]*$/;
const words = { passed: 'pass', failed: 'fail', unknown: 'unknown', cancelled: 'cancelled' } as const;
const cancellationLabels = { cancelling: 'Cancelling tests', requested: 'Cancellation requested', confirmed: 'Tests cancelled', unconfirmed: 'Cancellation not confirmed', denied: 'Cannot cancel', unsupported: 'Cannot cancel' };
function CancellationNotice({ cancellation, report }: { cancellation?: Cancellation | null; report: SendHistoryDetail['report'] }) {
  if (!cancellation || cancellation === 'cancelling') return null;
  const messages = {
    requested: 'Cancellation requested. Waiting for the cluster.',
    confirmed: report?.cases.some(c => c.verdict === 'cancelled') ? 'Tests cancelled on the cluster. Completed answers kept.' : report && report.verdict !== 'unknown' && report.cases.length > 0 ? 'Tests finished before cancellation.' : 'Test results could not be confirmed. Check cluster status.',
    unconfirmed: 'Cancellation not confirmed. Work may still be running.',
    denied: 'Cannot cancel with this cluster identity',
    unsupported: 'This Orka cannot cancel tests. Work may still be running.',
  };
  return <><p role="status">{messages[cancellation]}</p>
    {cancellation === 'denied' && <p>Work may still be running.</p>}</>;
}
const cancellationDetails = 'Orka marked these tests cancelled. Worker cleanup can continue; actions already taken are not undone.';
function SavedSend({ attempt, revision, onChanged }: { attempt: AttemptSummary; revision: string; onChanged?: () => void }) {
  const [open, setOpen] = useState(false);
  const [detail, setDetail] = useState<SendHistoryDetail>();
  const [checkedVerdict, setCheckedVerdict] = useState<AttemptSummary['verdict']>();
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const removeInvoker = useRef<HTMLButtonElement>(null);
  const keepDetails = useRef<HTMLButtonElement>(null);
  const savedDisclosure = useRef<HTMLElement>(null);
  useEffect(() => {
    if (!confirmRemove) return;
    keepDetails.current?.focus();
    return () => { (removeInvoker.current ?? savedDisclosure.current)?.focus(); };
  }, [confirmRemove]);
  const operation = useRef(false);
  const epoch = useRef(0);
  useEffect(() => () => { epoch.current++; }, []);
  useEffect(() => {
    if (!open) { setDetail(undefined); return; }
    if (operation.current) return;
    let mounted = true;
    const request = ++epoch.current;
    void sendHistoryDetail('send_history_details', attempt.id).then(value => {
      if (mounted && request === epoch.current) { setDetail(value); setError(undefined); }
    }, (failure: Error) => { if (mounted && request === epoch.current) setError(failure.message); });
    return () => { mounted = false; };
  }, [open, attempt.id, revision]);
  async function act(command: 'send_history_check' | 'send_history_remove' | 'send_history_cancel') {
    if (operation.current) return;
    operation.current = true; setBusy(true); setCancelling(command === 'send_history_cancel');
    const request = ++epoch.current;
    try {
      const value = await sendHistoryDetail(command, attempt.id);
      if (request === epoch.current) {
        setDetail(value); setError(undefined); setConfirmRemove(false);
        if (command !== 'send_history_remove') setCheckedVerdict(value.interrupted ? 'unknown' : value.report?.verdict ?? 'unknown');
        onChanged?.();
      }
    } catch (failure) { if (request === epoch.current) setError((failure as Error).message); }
    finally { operation.current = false; if (request === epoch.current) { setBusy(false); setCancelling(false); } }
  }
  const verdict = detail?.interrupted ? 'unknown' : detail?.report?.verdict ?? checkedVerdict ?? attempt.verdict;
  return <li>
    <div className="send-history-heading"><strong>{attempt.targetDisplay}</strong><span>Saved tests: {verdict === 'running' ? 'unknown' : words[verdict]}</span></div>
    <p>{attempt.plannedAgentName}</p><p>AI connection: {attempt.provider} · <time dateTime={new Date(attempt.time * 1000).toISOString()}>{new Date(attempt.time * 1000).toLocaleString()}</time></p>
    <Disclosure label="Show saved details" summaryRef={savedDisclosure} onToggle={event => { setOpen(event.currentTarget.open); if (!event.currentTarget.open) setConfirmRemove(false); }}>
      {open && <>
        {error && <p role="alert">{error}</p>}
        {!detail && !error && <p role="status">Reading saved details…</p>}
        {detail && <>
          {detail.interrupted && !detail.cancellation && <p role="status">Last seen running; current result unknown</p>}
          <CancellationNotice cancellation={cancelling ? 'cancelling' : detail.cancellation} report={detail.report} />
          {cancelling && <p role="status">Cancelling tests…</p>}
          {detail.detailState === 'legacy' && <p>This earlier Send has a summary only.</p>}
          {detail.detailState === 'removed' && <p>Saved details removed from this computer.</p>}
          {detail.detailState === 'omitted' && <p>Some details could not be saved.</p>}
          {detail.report && <><p>Saved on this computer</p>{detail.capturedAt !== null && <p>Captured <time dateTime={new Date(detail.capturedAt * 1000).toISOString()}>{new Date(detail.capturedAt * 1000).toLocaleString()}</time></p>}
            <TestResults report={detail.report} stale={false} /></>}
          {detail.availability === 'missing' && <p role="status">No longer available from the cluster</p>}
          {detail.availability === 'unavailable' && <p role="status">Cluster status unavailable. Reconnect this cluster in Clusters and try again. Saved answers are unchanged.</p>}
          {detail.availability === 'available' && <p role="status">Cluster status checked. No tests were submitted.</p>}
          {confirmRemove && <p role="alert">Remove saved details from this computer? Cluster data stays unchanged.</p>}
          <div className="workspace-step-actions">
            {confirmRemove ? <>
              <Button type="button" kind="secondary" className="send-history-remove" disabled={busy} onClick={() => { void act('send_history_remove'); }}>Remove local copy</Button>
              <Button ref={keepDetails} type="button" kind="secondary" disabled={busy} onClick={() => setConfirmRemove(false)}>Keep saved details</Button>
            </> : <>
              {detail.canCheck && <Button type="button" kind="secondary" disabled={busy} onClick={() => { void act('send_history_check'); }}>Check cluster status</Button>}
              {detail.canCancel && detail.cancellation !== 'unsupported' && <Button type="button" kind="secondary" disabled={busy} onClick={() => { void act('send_history_cancel'); }}>{detail.cancellation ? 'Retry cancellation' : 'Cancel tests'}</Button>}
              {detail.canRemove && <Button ref={removeInvoker} type="button" kind="quiet" className="send-history-remove" disabled={busy} onClick={() => setConfirmRemove(true)}>Remove saved details</Button>}
            </>}
          </div>
          {busy && <p role="status">Updating saved details…</p>}
        </>}
      </>}
      <Details hint="Saved identity"><dl className="cluster-details">
        <div><dt>Agent UID</dt><dd>{attempt.agentUid ?? 'Not confirmed'}</dd></div>
        <div><dt>Agent file hash</dt><dd>{attempt.source.agent}</dd></div>
        <div><dt>Test file hash</dt><dd>{attempt.source.tests}</dd></div>
        {detail?.model && <div><dt>Model</dt><dd>{detail.model}</dd></div>}
        {detail?.report?.cases.some(c => c.verdict === 'cancelled') && <p>{cancellationDetails}</p>}
      </dl></Details>
    </Disclosure>
  </li>;
}
const historyLimits = 'Up to 256 Sends, 64 MiB total and 4 MiB per Send. Old terminal details are evicted first. Interrupted Sends are not resumed. Checking their status never sends tests again. Removing saved details changes only this computer, not the cluster. Removed or evicted answers may not be recoverable.';
/** Beside a Send card, Past Sends appears once a Send has been saved, and its limits move into the Send card's Details. */
export function SendHistory({ revision, onChanged, beside = false }: { revision: string; onChanged?: () => void; beside?: boolean }) {
  const [history, setHistory] = useState<AttemptSummary[]>();
  const [error, setError] = useState<string>();
  const [retry, setRetry] = useState(0);
  useEffect(() => {
    let mounted = true;
    void sendHistory().then(value => {
      if (mounted) { setHistory(value); setError(undefined); }
    }, (failure: Error) => { if (mounted) setError(failure.message); });
    return () => { mounted = false; };
  }, [revision, retry]);
  if (beside && !error && !history?.length) return null;
  return <section className="send-history card" aria-labelledby="past-sends-title"><h3 id="past-sends-title">Past Sends</h3>
    <p className="muted">Earlier Sends and their test results. An interrupted Send may still be running on the cluster.</p>
    {!beside && <Details hint="Saved results and limits"><p>{historyLimits}</p></Details>}
    {error ? <><p role="alert">{error}</p><Button type="button" kind="secondary" onClick={() => setRetry(v => v + 1)}>Retry saved Sends</Button></>
      : history ? history.length ? <ol>{history.map(attempt => <SavedSend key={attempt.id} attempt={attempt} revision={revision} onChanged={onChanged} />)}</ol> : <p>No saved Sends yet.</p> : <p role="status">Reading saved Sends…</p>}
  </section>;
}
export default function Send({ documentId = SAMPLE_DOCUMENT_ID, place, source, model, agentName, testCount, local, stale, blocked, onChooseCluster, onReloadSource, onSeeInOverview, onFixLocal, onFixInDesigner, onActivity, startSend: startOwnedSend }: {
  documentId?: string; place: SelectedPlace; source?: SourceId; model?: string; agentName?: string; testCount?: number; local?: RunSnapshot; stale: boolean;
  blocked?: string; onChooseCluster?: () => void; onReloadSource?: () => Promise<void>; onFixInDesigner?: () => void;
  /** Opens Overview on the agent recorded for this native Send attempt. */
  onSeeInOverview?: (sendId: string) => void; onFixLocal?: (testId: string) => void;
  /** True while this card holds a Send in progress or its result. */
  onActivity?: (active: boolean) => void;
  startSend?: SendStart;
}) {
  const [status, setSnapshot] = useState<SendStatus>();
  const snapshot = status?.documentId === documentId ? status.view : null;
  const foreignBusy = status?.documentId === documentId && status.busy?.documentId !== documentId ? status.busy : null;
  const [message, setMessage] = useState<string>();
  const [controlCancelling, setControlCancelling] = useState(false);
  const [busy, setBusy] = useState(false);
  const [historyRevision, setHistoryRevision] = useState(0);
  const admitted = useRef(false); const epoch = useRef(0);
  useEffect(() => {
    let mounted = true; let polling = false;
    admitted.current = false; setBusy(false); setControlCancelling(false); setMessage(undefined); setReloadError(undefined);
    async function observe() {
      if (polling || admitted.current) return;
      polling = true; const request = epoch.current;
      try { const result = await sendCall('send_status', { documentId }); if (mounted && request === epoch.current) { setSnapshot(result); setMessage(undefined); } }
      catch (error) { if (mounted && request === epoch.current) setMessage((error as Error).message); }
      finally { polling = false; }
    }
    void observe(); const timer = window.setInterval(() => { void observe(); }, 500);
    return () => { mounted = false; epoch.current++; window.clearInterval(timer); };
  }, [documentId]);
  const target = place.kind === 'cluster' ? place.target : undefined;
  const providerId = place.kind === 'cluster' ? place.providerId : undefined;
  const provider = place.kind === 'cluster' ? place.providers?.find(p => p.id === providerId) : undefined;
  const [refresh, setRefresh] = useState(0);
  const [check, setCheck] = useState<{ key: string; value?: SendCheck; error?: string }>();
  const [reloadError, setReloadError] = useState<string>();
  const targetId = target?.id;
  const agentHash = source?.agent; const testsHash = source?.tests;
  const previousSend = useRef<{ id: string; state: string } | undefined>(undefined);
  const previousBusy = useRef<string | undefined>(undefined);
  const busyDocumentId = foreignBusy?.documentId;
  const sendId = snapshot?.id; const sendState = snapshot?.state;
  useEffect(() => {
    // Switching documents hides the old snapshot before the new status reply; that is not settlement.
    if (status?.documentId !== documentId) return;
    const previous = previousSend.current;
    previousSend.current = sendId && sendState ? { id: sendId, state: sendState } : undefined;
    const previousBusyDocument = previousBusy.current;
    const foreignFinished = !!previousBusyDocument && !busyDocumentId;
    previousBusy.current = busyDocumentId;
    const finished = !!sendId && !!sendState && sendState !== 'running'
      && previous?.id === sendId && previous.state === 'running';
    if (foreignFinished || finished) setRefresh(value => value + 1);
  }, [documentId, status?.documentId, sendId, sendState, busyDocumentId]);
  const checkKey = JSON.stringify([documentId, targetId, providerId, agentHash, testsHash, refresh]);
  const checkingEnabled = !blocked && !!targetId && !!providerId && !!agentHash && !!testsHash;
  useEffect(() => {
    if (!checkingEnabled || !targetId || !providerId) return;
    let mounted = true;
    void sendPreflight(targetId, providerId, documentId).then(value => {
      if (mounted) setCheck({ key: checkKey, value });
    }, (error: Error) => { if (mounted) setCheck({ key: checkKey, error: error.message }); });
    return () => { mounted = false; };
  }, [checkingEnabled, checkKey, targetId, providerId, documentId]);
  const checked = checkingEnabled && check?.key === checkKey ? check : undefined;
  const matched = checked?.value && sameSource(source, checked.value.source) === true;
  const mismatched = checked?.value?.source != null && !matched;
  const pending = place.kind === 'cluster' && !target ? place.pending : undefined;
  const reason = blocked ?? (foreignBusy ? `${foreignBusy.name} is sending tests.` : undefined) ?? (!target || !provider ? pending
    ? pending.unreachable ? `Can’t reach ${pending.name}. Check your network or VPN, then send.` : pending.key ? `${pending.name} needs reconnecting. Reconnect it in Clusters, then send.` : `Finish connecting ${pending.name} in Clusters, then send.`
    : 'Choose a cluster and AI connection in Clusters first'
    : !agentHash || !testsHash ? 'Saved file versions are unavailable. Open your agent again before sending.'
    : !checked ? 'Checking this destination…' : checked.error ?? (mismatched ? 'Your saved files changed. Reload them to check this destination.'
    : !checked.value?.canSend ? 'Resolve the destination checks before sending.' : undefined));
  const canSeparate = !blocked && !foreignBusy && matched && !!checked?.value?.canSeparate && !!target && !!provider;
  // Only the first Send creates; every later one is an update of the linked agent. Rerunning an
  // unchanged agent is a result action (below), never the card's primary wording.
  const action = checked?.value?.action;
  const sendLabel = !action || action === 'create' ? 'Send and run tests' : 'Update agent and run tests';
  const againLabel = action === 'unchanged' ? 'Run cluster tests again' : sendLabel;
  async function mutate(command: 'send_start' | 'send_cancel', separateAgent = false) {
    if (admitted.current) return;
    let args: Record<string, unknown>;
    if (command === 'send_start') {
      if ((separateAgent ? !canSeparate : !!reason) || !target || !providerId || !checked?.value?.source) return;
      args = { targetId: target.id, providerId, expectedSource: checked.value.source, ...(separateAgent ? { separateAgent: true } : {}) };
    } else {
      if (!snapshot) return;
      args = { sendId: snapshot.id };
    }
    admitted.current = true; setBusy(true); const request = ++epoch.current;
    try {
      // App observes admission before this editor's epoch/unmount guards can discard its reply.
      const result = await (command === 'send_start' && startOwnedSend ? startOwnedSend({ ...args, documentId }) : sendCall(command, { ...args, documentId }));
      if (request === epoch.current) {
        // A fast terminal admission still refreshes this card's destination checks.
        if (command === 'send_start' && result.view && result.view.state !== 'running') setRefresh(value => value + 1);
        setSnapshot(result); setMessage(undefined);
      }
    } catch (error) { if (request === epoch.current) setMessage((error as Error).message); }
    finally { if (request === epoch.current) { admitted.current = false; setBusy(false); } }
  }
  async function control(command: 'send_history_check' | 'send_history_cancel') {
    if (admitted.current || !snapshot) return;
    admitted.current = true; setBusy(true); const request = ++epoch.current;
    setControlCancelling(command === 'send_history_cancel');
    try {
      await sendHistoryDetail(command, snapshot.id);
      setHistoryRevision(value => value + 1);
      setRefresh(value => value + 1);
      const result = await sendCall('send_status', { documentId });
      if (request === epoch.current) { setSnapshot(result); setMessage(undefined); }
    } catch (error) { if (request === epoch.current) setMessage((error as Error).message); }
    finally { if (request === epoch.current) { admitted.current = false; setBusy(false); setControlCancelling(false); } }
  }
  const running = snapshot?.state === 'running';
  const cancellation = snapshot?.cancellation;
  const cancelling = controlCancelling || cancellation === 'cancelling';
  const retryCancel = !running && (cancellation === 'requested' || cancellation === 'unconfirmed' || cancellation === 'denied');
  const checkCancellation = !running && !!cancellation && (cancellation !== 'confirmed' || !snapshot?.report || snapshot.report.verdict === 'unknown');
  const samePlace = snapshot?.targetId === target?.id && snapshot?.providerId === providerId;
  // A temporary reload block must not promote cached editor hashes to fresh evidence.
  const resultSource = target && providerId ? checked?.value?.source ?? undefined : source;
  const editorCurrent = sameSource(source, snapshot?.source) === true;
  const current = !stale && editorCurrent && sameSource(resultSource, snapshot?.source) === true;
  const localCurrent = !stale && local?.sourceCurrent !== false && sameSource(source, local?.source) === true && sameSource(resultSource, local?.source) === true;
  const unconfirmed = !!snapshot?.source && !stale && editorCurrent && !resultSource;
  const targetName = snapshot?.targetName ?? (snapshot?.targetId === target?.id ? target?.context_name : undefined);
  const outdated = !!snapshot && (!samePlace || (!!snapshot.source && !current));
  const revisionExplanation = snapshot?.source && !current ? changedFiles(editorCurrent ? resultSource : source, snapshot.source, stale) : undefined;
  const preWriteFailure = snapshot?.error && snapshot.stage !== 'stopped' && !cancellation && !snapshot.pending && !snapshot.acknowledged.length ? snapshot.failure : undefined;
  const uncertain = !preWriteFailure && (snapshot?.state === 'unknown' || snapshot?.report?.verdict === 'unknown');
  const unhealthy = !!cancellation && cancellation !== 'confirmed';
  const needsAttention = !!snapshot?.error && (snapshot.error.startsWith('update') && snapshot.error !== 'updateUnconfirmed' || snapshot.error === 'earlierWork');
  // One pill word per piece of evidence; a ready destination is never presented as a pass.
  const [resultState, pillWord]: [Status, string | undefined] = running || busy ? ['running', cancelling ? 'Cancelling tests' : 'Running tests']
    : outdated ? ['stale', !samePlace ? 'Earlier result' : unconfirmed ? 'Revision not confirmed' : 'Earlier files']
    : unhealthy ? ['needs-you', cancellationLabels[cancellation]]
    : preWriteFailure ? ['needs-you', 'Not sent']
    : needsAttention ? ['needs-you', 'Needs you']
    : uncertain ? ['stale', 'Result unknown']
    : snapshot?.report?.verdict === 'passed' ? ['passed', 'Passed']
    : snapshot?.report?.verdict === 'failed' ? ['failed', 'Failed']
    : snapshot?.report?.verdict === 'cancelled' ? ['not-started', 'Cancelled']
    : snapshot?.error ? needsAttention ? ['needs-you', 'Needs you'] : ['failed', 'Failed']
    : checkingEnabled && !checked ? ['running', 'Checking destination']
    : !target || !provider || !agentHash || !testsHash || blocked ? ['not-started', 'Not started']
    : reason ? ['needs-you', 'Needs you'] : ['passed', 'Ready to send'];
  const passedCount = snapshot?.report?.cases.filter(c => c.verdict === 'passed').length ?? 0;
  const headline = outdated ? 'Earlier result' : running || busy ? 'Tests on your cluster' : unhealthy ? (cancellation === 'requested' ? 'Waiting for the cluster' : 'Tests may still be running')
    : preWriteFailure ? 'Could not send' : needsAttention ? 'Send needs attention' : uncertain ? 'Outcome not confirmed' : snapshot?.report?.verdict === 'cancelled' ? 'Tests cancelled on the cluster'
    : snapshot?.report ? `${passedCount} of ${snapshot.report.cases.length} tests passed` : 'Send your agent';
  // A known failure on exactly the current saved files (the same comparison the "This computer" row uses).
  const failing = localCurrent ? local?.report?.cases.find(c => c.verdict === 'failed') : undefined;
  const panel = useRef<HTMLElement>(null);
  const [warning, setWarning] = useState<{ anchor: HTMLElement; separate: boolean }>();
  const showWarning = !!warning && !!failing && (warning.separate ? canSeparate : !reason) && !busy && !running;
  useEffect(() => {
    if (!warning || showWarning) return;
    // Saving, a source change or a blocked destination invalidates the warning: no enabled Send anyway.
    setWarning(undefined);
    if (warning.anchor.isConnected && !(warning.anchor as HTMLButtonElement).disabled) warning.anchor.focus(); else panel.current?.focus();
  }, [warning, showWarning]);
  const startSend = (anchor: HTMLElement, separate = false) => { if (failing) setWarning({ anchor, separate }); else void mutate('send_start', separate); };
  const seeOverview = !running && !!onSeeInOverview && !!snapshot
    // A reused agent is already owned even when an update's Stop left this view without its receipt; native re-checks the recorded UID.
    && (snapshot.acknowledged.some(r => r.kind === 'Agent' && r.uid) || snapshot.agentAction === 'update' || snapshot.agentAction === 'unchanged');
  const stages: Record<string, string> = { ...sendErrors, capture: 'Reading your saved files', access: 'Confirming cluster access', preflight: 'Checking the AI connection and tools', storage: 'Saving the Send summary', submit: 'Starting your tests', observe: 'Waiting for answers and evaluating tests', stopped: 'Stopped watching', done: 'Tests finished' };
  const localEvidence = !local?.report ? 'Not run' : localCurrent ? ({ passed: 'Passed on these files', failed: 'Failed', unknown: 'Result unknown', cancelled: 'Cancelled' })[local.report.verdict]
    : local.sourceCurrent === false || sameSource(source, local.source) === false ? 'Earlier files' : 'Revision not confirmed';
  const rows = !mismatched ? checked?.value?.rows ?? [] : [];
  const failingChecks = rows.filter(row => row.status === 'blocked' || row.status === 'cannotCheck');
  const passedChecks = rows.filter(row => row.status === 'allowed').length;
  const checkRows = (items: SendCheck['rows']) => <ul>{items.map(row => <li key={`${row.label}-${row.message}`} data-state={row.status}>
    <span className="preflight-state"><StatusIcon state={row.status === 'allowed' ? 'passed' : row.status === 'blocked' ? 'needs-you' : row.status === 'cannotCheck' ? 'needs-you' : 'not-started'} />{{ allowed: 'Ready', blocked: 'Blocked', cannotCheck: 'Can’t check', unverified: 'Unverified' }[row.status]}</span>
    <div><b>{toolRow.test(row.label) ? <code className="code-chip">{row.label}</code> : row.label}</b><p>{row.message}</p></div>
  </li>)}</ul>;
  const refreshDestination = (kind: 'primary' | 'secondary') => mismatched ? <Button type="button" kind={kind} disabled={busy || running || !onReloadSource} onClick={() => {
    setReloadError(undefined);
    void onReloadSource?.().catch(() => setReloadError('Your saved files could not be reloaded. Your draft is still here.'));
  }}>Reload saved files</Button> : <Button type="button" kind={kind} disabled={busy || running} onClick={() => setRefresh(v => v + 1)}>Check again</Button>;
  // Recovery takes precedence over navigation, even when an agent was created successfully.
  // Status/cancellation act on the recorded Send; a new Send still uses the selected destination.
  const recovery = checkCancellation ? 'status' : mismatched ? 'reload' : blocked && !snapshot ? 'blocked' : !target || !provider ? 'choose' : checked && reason ? 'check' : undefined;
  const passedResult = !outdated && snapshot?.report?.verdict === 'passed';
  const cancelledResult = !outdated && !recovery && snapshot?.report?.verdict === 'cancelled';
  const fixResult = !outdated && !uncertain && !unhealthy && !snapshot?.error && snapshot?.report?.verdict === 'failed' && snapshot.report.cases.some(c => c.phase === 'Succeeded' && c.assertions.some(a => a.verdict === 'failed')) && onFixInDesigner;
  const sendButton = (kind: 'primary' | 'secondary') => <Button type="button" kind={kind} disabled={!!reason || busy || !!message} title={reason} onClick={event => startSend(event.currentTarget)}>{snapshot ? againLabel : sendLabel}</Button>;
  const overviewButton = (kind: 'primary' | 'secondary' | 'quiet') => seeOverview && snapshot && onSeeInOverview && <Button type="button" kind={kind} onClick={() => onSeeInOverview(snapshot.id)}>See in Overview</Button>;
  const retryCancellation = retryCancel && <Button type="button" kind="secondary" disabled={busy} onClick={() => { void control('send_history_cancel'); }}>Retry cancellation</Button>;
  const changeButton = target && <Button type="button" kind="quiet" disabled={busy || running || !onChooseCluster} title={busy || running ? 'Wait for this Send to finish before changing the destination.' : !onChooseCluster ? 'Change the destination in Clusters.' : undefined} onClick={onChooseCluster}>Change</Button>;
  const primaryAction = recovery === 'status' ? <Button type="button" kind="primary" disabled={busy} onClick={() => { void control('send_history_check'); }}>Check cluster status</Button>
    : recovery === 'reload' ? refreshDestination('primary')
    // A blocked destination keeps its Send action in view, disabled, with Check again beside it.
    : recovery === 'check' ? sendButton('primary')
    : recovery === 'blocked' ? <Button type="button" kind="primary" disabled title={blocked}>{target && provider ? sendLabel : 'Send to a cluster'}</Button>
    : recovery === 'choose' ? <Button type="button" kind="secondary" onClick={onChooseCluster} disabled={!onChooseCluster}>Choose a cluster</Button>
    // Rerunning comes first, as on every result; fixing the agent is the one primary action.
    : fixResult ? <>{sendButton('secondary')}<Button type="button" kind="primary" disabled={busy} onClick={onFixInDesigner}>Fix in Designer</Button></>
    // A passing result has nothing left to fix: running it again and seeing it in Overview are equal choices.
    : passedResult && seeOverview ? sendButton('secondary') : sendButton('primary');
  const secondaryAction = recovery === 'status' ? retryCancellation : recovery === 'check' ? refreshDestination('secondary') : recovery === 'blocked' ? undefined : recovery ? overviewButton('secondary')
    : fixResult ? overviewButton('secondary') : passedResult && seeOverview ? overviewButton('secondary') : overviewButton(cancelledResult ? 'quiet' : 'secondary');
  // canSend means an attempt is permitted; advisory "unverified" rows (inference, create proof) stay with the collapsed checks.
  const destinationReady = !!checked?.value?.canSend && !mismatched;
  const readyToSend = destinationReady && !reason && !busy && !running && !message;
  const destinationModel = checked?.value?.model ?? model;
  const hasHappened = !!(foreignBusy || message || snapshot || controlCancelling);
  const active = !!snapshot || busy || running;
  useEffect(() => { onActivity?.(active); }, [active, onActivity]);
  // The checks belong to the next Send: once a result is shown they fold away unless they block it.
  const blockedByChecks = recovery === 'check' && checkingEnabled && !!checked && !destinationReady;
  // After a result they move into Details, where advisory rows stay readable before a rerun.
  const checksInline = !snapshot || outdated || blockedByChecks;
  const checksDisclosure = checkingEnabled && !!checked && rows.length > 0 && <Disclosure className="send-checks send-preflight" label={`${readyToSend ? 'Ready to send: ' : ''}${passedChecks} check${passedChecks === 1 ? '' : 's'} passed`}>
    {checkRows(destinationReady ? rows : rows.filter(row => row.status !== 'blocked' && row.status !== 'cannotCheck'))}
    {reloadError && destinationReady && <p role="alert">{reloadError}</p>}
  </Disclosure>;
  const reasonHint = !checkingEnabled && reason && (blocked || !foreignBusy) && <p className="muted send-reason">{reason}</p>;
  // A result keeps the selected destination in its title; an earlier one names its own place in the summary.
  const resultName = target?.context_name ?? targetName;
  const headlineTone = running || busy || outdated ? '' : snapshot?.report?.verdict === 'passed' ? ' send-headline-passed' : snapshot?.report?.verdict === 'failed' ? ' send-headline-failed' : '';
  return <><h2 className="section-label">Team cluster</h2><section ref={panel} tabIndex={-1} className="send-panel card" aria-label="Send and cluster tests">
    <LongCard title={snapshot && resultName ? <>To <code className="code-chip">{resultName}</code></> : 'Send your agent'} status={<><StatusPill state={resultState}>{pillWord}</StatusPill><span className="status-description">{outdated ? unconfirmed || !samePlace ? undefined : 'Not run since your edit' : running || busy || !snapshot ? undefined : unhealthy ? undefined : uncertain ? snapshot.stage === 'stopped' && !cancellation ? 'Stopped watching' : undefined : undefined}</span></>}
      summary={snapshot && !samePlace && targetName && <>Earlier result on <code className="code-chip">{targetName}</code>.</>}
      action={snapshot && changeButton}>
    {showWarning && failing && <SendWarning anchor={warning.anchor} test={failing.id}
      onFix={() => { setWarning(undefined); onFixLocal?.(failing.id); }}
      onSend={() => { setWarning(undefined); void mutate('send_start', warning.separate); }}
      onDismiss={focusAnchor => { setWarning(undefined); if (focusAnchor) warning.anchor.focus(); }} />}
   <p className="sr-only test-announcement" role="status" aria-live="polite" aria-atomic="true">{!running ? outdated ? revisionExplanation : cancellation && cancellation !== 'confirmed' ? `${cancellationLabels[cancellation]}.` : snapshot?.stage === 'stopped' && !cancellation ? 'Stopped watching.' : uncertain ? 'Test result unknown.' : resultAnnouncement(snapshot?.report) : undefined}</p>
    {recovery === 'choose' && reasonHint}
    {!running && !busy && target && <p className="send-what">{agentName ? <code className="code-chip">{agentName}</code> : 'Your saved agent'}{testCount !== undefined ? ` with ${testCount} test${testCount === 1 ? '' : 's'}` : ' and test files'}{provider && <>, {destinationModel ? modelLabel(destinationModel) : provider.name}{provider.ready ? ', checked when tests run' : ' · AI connection not ready'}</>}.{target && <> Into <code className="code-chip">{target.service_namespace}/{target.service_name}</code> on <code className="code-chip">{target.context_name}</code>, namespace <code className="code-chip">{target.watched_namespace}</code>.</>}</p>}
    {failing && !snapshot && <p className="send-local"><b>This computer</b> <span>Failed</span></p>}
    {checkingEnabled && !destinationReady && <section className="send-preflight" aria-label="Before Send" aria-busy={!checked}>
      {failingChecks.length > 0 && <h4 className="section-label">Before Send</h4>}
      {checkRows(failingChecks)}
      {reason && !blockedByChecks && <p role={checked ? 'alert' : 'status'}>{reason}</p>}
      {!checked && <Elapsed />}
      {reloadError && <p role="alert">{reloadError}</p>}
    </section>}
    {checksInline && !blockedByChecks && checksDisclosure}
    {hasHappened && <div className="send-result">
    {snapshot && <h4 className={`send-headline${headlineTone}`}>{headline}</h4>}
    {foreignBusy && <p role="status">{foreignBusy.name} is sending tests.</p>}
    {message && <p role="alert">{message}</p>}
    {snapshot?.storageError && snapshot.error !== 'storage' && <p role="alert">Bridge could not save this Send. Its saved summary may be missing or unknown.</p>}
    {(running || controlCancelling) && <TestProgress stage={cancelling ? 'Cancelling tests…' : stages[snapshot!.stage]} />}
    {!running && snapshot?.agentAction && snapshot.agentAction !== 'unchanged' && snapshot.acknowledged.some(resource => resource.kind === 'Agent') && <p role="status">{{ create: 'Agent created on the cluster.', update: 'Agent updated on the cluster.' }[snapshot.agentAction]}</p>}
    <CancellationNotice cancellation={cancelling ? 'cancelling' : cancellation} report={snapshot?.report ?? null} />
    {snapshot?.report?.cases.some(c => c.verdict === 'cancelled') && <p className="muted">{cancellationDetails}</p>}
    {snapshot?.stage === 'stopped' && !cancellation && <p role="status">Stopped watching. The cluster may still be running checks.</p>}
    {snapshot?.error && snapshot.stage !== 'stopped' && !cancellation && (preWriteFailure
      ? <SendFailureDetails key={snapshot.id} failure={preWriteFailure} />
      : <p role="alert">{sendErrors[snapshot.error as keyof typeof sendErrors]}</p>)}
    {snapshot && !samePlace && <p role="status">This result belongs to another cluster or AI connection, not your current selection.</p>}
    {revisionExplanation && <p className="muted">{revisionExplanation}</p>}
    {outdated && uncertain && !snapshot?.report && <p>Earlier result unknown</p>}
    <TestResults report={snapshot?.report} stale={outdated} collapsed />
    </div>}
    <div className="workspace-step-actions send-actions">{running ? <Button type="button" kind="secondary" disabled={busy || cancelling} onClick={() => { void mutate('send_cancel'); }}>Cancel tests</Button>
      : <>{primaryAction}{secondaryAction}{!snapshot && recovery !== 'choose' && changeButton}</>}
    </div>
    {blockedByChecks && reason && <p className="muted send-reason" role="alert">{reason}</p>}
    {recovery !== 'choose' && reasonHint}
    {blockedByChecks && checksDisclosure}
    {/* Open while tests run, where it explains what Cancel keeps and offers a separate agent. */}
    <Details key={running ? 'running' : 'settled'} hint="How Send works, checks and file hashes" defaultOpen={running}>
      {/* What a Send does and what Cancel keeps, then the other ways to send, then the checks, then the evidence. */}
      <h5 className="section-label">How Send works</h5>
      <p>Repeated Sends use the same linked agent, kept on the cluster even if a test fails. Sending requires permission to create an agent and run its tests. Updating a changed agent also requires permission to patch that agent; unchanged tests do not. Saved answers and test receipts remain in Past Sends on this computer, within its retention limits. Cancel tests requests cancellation of this Send's unfinished tests. It keeps the agent, tests and completed answers. Closing Bridge only ends watching.</p>
      {!running && <div className="workspace-step-actions">
        {recovery && recovery !== 'check' && recovery !== 'blocked' && sendButton('secondary')}
        {recovery === 'status' && overviewButton('secondary')}
        {recovery !== 'choose' && (!target || !provider) && <Button type="button" kind="secondary" onClick={onChooseCluster} disabled={!onChooseCluster}>Choose a cluster</Button>}
        {canSeparate && <Button type="button" kind="secondary" disabled={busy} onClick={event => startSend(event.currentTarget, true)}>Send as a separate agent</Button>}
        {checkingEnabled && checked && recovery !== 'reload' && recovery !== 'check' && refreshDestination('secondary')}
      </div>}
      {!running && canSeparate && <p>Sends as a new agent; the old one keeps running.</p>}
      {!checksInline && checksDisclosure}
      <h5 className="section-label">Resources and file hashes</h5>
      <dl className="cluster-details"><div><dt>Source</dt><dd>Your saved agent and test files</dd></div>
        <div><dt>This computer</dt><dd>{localEvidence}</dd></div>
        {target && <div><dt>Destination</dt><dd><code>{target.context_name}</code> · <code>{target.watched_namespace}</code></dd></div>}
        {provider && <div><dt>AI connection</dt><dd><code>{provider.name}</code></dd></div>}
        {snapshot && <><div><dt>Result destination</dt><dd>{targetName ?? 'Not confirmed'}</dd></div>
          <div><dt>Model sent</dt><dd><code>{snapshot.model ?? 'Not captured'}</code></dd></div></>}
      </dl>
      {snapshot && <>{snapshot.agentName && <GeneratedValue label="Planned agent" value={snapshot.agentName} />}
      {snapshot.source && <><GeneratedValue label="Agent file hash" value={snapshot.source.agent} /><GeneratedValue label="Test file hash" value={snapshot.source.tests} /></>}
      {snapshot.acknowledged.map(r => <GeneratedValue key={`${r.kind}-${r.uid}`} label={r.kind} value={r.name} />)}
      {snapshot.pending && <GeneratedValue label={`Possibly created ${snapshot.pending.kind}`} value={snapshot.pending.name} />}</>}
      <p>Past Sends keeps {historyLimits[0].toLowerCase()}{historyLimits.slice(1)}</p>
    </Details>
    </LongCard>
  </section><SendHistory beside onChanged={() => setRefresh(value => value + 1)} revision={`${historyRevision}:${documentId}:${status?.busy?.documentId ?? ''}:${snapshot?.id ?? ''}:${snapshot?.state ?? ''}:${snapshot?.stage ?? ''}:${snapshot?.cancellation ?? ''}:${snapshot?.storageError ?? false}`} /></>;
}
