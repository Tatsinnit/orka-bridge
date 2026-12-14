import './designer.css';
import { isTauri } from '@tauri-apps/api/core';
import { Disclosure } from '../components/Disclosure';
import { Button } from '../components/Button';
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { SAMPLE_DOCUMENT_ID, REPO_SAVE_CONFLICT, agentCall, agentInfo, storageCopy, type AgentPair, type SaveState, type SourceId } from './agent-api';
import Run from './Run';
import { Details } from '../components/DesignSystem';
import { DesignerTests } from '../components/DesignerTests';
import { isTestDraft, testDefinitions } from './test-definitions';
import TryTask from './TryTask';
import { historyPlace } from '../components/ConversationHistory';
import { readWorkspaceCatalog, type WorkspaceCatalogReply } from '../catalog';
import AgentParts from './AgentParts';
import FileEditor from './FileEditor';
import FileLocation from './FileLocation';
import NewAgent from './NewAgent';
import { listDocuments, selectDocument, type AgentEntry } from './documents-api';
import { readAgentName, readForm } from './agent-form';
import { modelLabel } from './model-label';
import type { RunSnapshot } from './run-api';
import type { SelectedPlace } from '../clusters/api';
import Send, { SendHistory } from '../clusters/Send';
import type { SendStart } from '../clusters/use-send-settlement';
import { rovingIndex, rovingKeyDown } from '../components/roving';

export type DocumentAction = { id: number; documentId: string; action: 'open' | 'chat' | 'run' | 'send' | 'file' };

// A save can fail for a moment: on Windows another program reading the agent file can stop Bridge replacing it. Autosave
// tries once more after a short pause before it says the draft wasn't saved, as Try saving again would; a failed save
// leaves the files for the next one to reconcile. A file changed on disk is the person's to reconcile, so never retried.
const saveRetryDelays = [300];
async function saveAgent(content: string, documentId: string, expectedSource: SourceId | undefined, mounted: () => boolean) {
  for (let attempt = 0; ; attempt++) {
    try { return await agentCall('agent_save', content, documentId, expectedSource); }
    catch (failure) {
      if (attempt >= saveRetryDelays.length || failure instanceof Error && failure.message === REPO_SAVE_CONFLICT) throw failure;
      await new Promise(resolve => setTimeout(resolve, saveRetryDelays[attempt]));
      if (!mounted()) throw failure;
    }
  }
}

export default function Example({ sampleRevision = 0, actionRequest, onActionHandled, onActionRefused, agentsRevision = 0, onRegistered, documentId = SAMPLE_DOCUMENT_ID, persistInitialSelection = false, openDocumentRequest = 0, newAgentRequest = 0, onNewAgentHandled, onDocument, active = true, setupPending = false, workspaceReady = true, localUnavailable, remote = false, accessLost = false, catalogPaused = false, catalogKey, localCatalogBlocker, workspaceWaiting, place = { kind: 'thisComputer' }, onChooseCluster, actions, onPair, onRun, onSaveState, onStale, onSeeInOverview, startSend, onChatBlocked, onCreating, onView }: {
  actionRequest?: DocumentAction; onActionHandled?: (id: number) => void;
  /** Called before onActionHandled when the action was dropped without being applied. */
  onActionRefused?: (id: number) => void;
  sampleRevision?: number; agentsRevision?: number; onRegistered?: () => void; documentId?: string; persistInitialSelection?: boolean; openDocumentRequest?: number; newAgentRequest?: number; onNewAgentHandled?: () => void; onDocument?: (id: string) => void; active?: boolean; setupPending?: boolean; workspaceReady?: boolean; remote?: boolean; accessLost?: boolean;
  /** Why this computer can't run agents on this build, said where Designer would wait for the workspace. */
  localUnavailable?: string; catalogPaused?: boolean; catalogKey?: number;
  /** Why this computer's workspace isn't ready, when it is more than waiting for it to start (it stopped by itself). */
  workspaceWaiting?: string;
  /** Why this computer's tools and models can't load: its workspace isn't ready, or it has no AI connected. */
  localCatalogBlocker?: 'workspace' | 'ai'; place?: SelectedPlace; onChooseCluster?: () => void; actions?: ReactNode;
  onPair?: (pair: AgentPair | undefined, documentId: string) => void; onRun?: (snapshot: RunSnapshot | undefined, documentId: string) => void;
  onSaveState?: (state: SaveState, documentId: string) => void; onStale?: (stale: boolean, documentId: string) => void; onSeeInOverview?: (sendId: string) => void; startSend?: SendStart;
  // Reports why the open agent can't try a task, so Home's Try a task for the same agent can apply the same gate.
  onChatBlocked?: (documentId: string, reason: string | undefined) => void;
  /** True while New agent is showing instead of an open agent. */
  onCreating?: (creating: boolean) => void;
  /** Reports the view shown, for Back and Forward. */
  onView?: (view: 'Agent' | 'Try' | 'File') => void;
}) {
  const [boundDocument, setBoundDocument] = useState(documentId);
  const [requestedDocument, setRequestedDocument] = useState(documentId);
  const [selectionNeeded, setSelectionNeeded] = useState(persistInitialSelection);
  const requestedNow = useRef(documentId);
  const observedDocument = useRef(documentId);
  const requestDocument = useCallback((id: string) => { requestedNow.current = id; setRequestedDocument(id); setSelectionNeeded(true); }, []);
  const [wantsCreate, setWantsCreate] = useState(newAgentRequest > 0);
  const [creating, setCreating] = useState(false);
  useEffect(() => { onCreating?.(creating); }, [creating, onCreating]);
  const [entries, setEntries] = useState<AgentEntry[]>();
  const [listAttempt, setListAttempt] = useState(0);
  const [selectionError, setSelectionError] = useState<string>();
  const [selecting, setSelecting] = useState(false);
  const mounted = useRef(true);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
  useEffect(() => { if (observedDocument.current !== documentId) { observedDocument.current = documentId; requestDocument(documentId); } }, [documentId, requestDocument]);
  useEffect(() => { if (newAgentRequest) setWantsCreate(true); }, [newAgentRequest]);
  const handledOpen = useRef(openDocumentRequest);
  useEffect(() => {
    if (!openDocumentRequest || handledOpen.current === openDocumentRequest) return;
    handledOpen.current = openDocumentRequest;
    setWantsCreate(false); setCreating(false); requestDocument(documentId);
  }, [openDocumentRequest, documentId, requestDocument]);
  const [catalogAttempt, setCatalogAttempt] = useState(0);
  const [catalog, setCatalog] = useState<{ key: string; attempt: number; reply?: WorkspaceCatalogReply }>();
  const targetId = place.kind === 'cluster' ? place.target?.id : undefined;
  const providerId = place.kind === 'cluster' ? place.providerId : undefined;
  const catalogIdentity = `${catalogKey}/${remote}/${targetId}/${providerId}`;
  const catalogEnabled = catalogKey !== undefined && !setupPending && (!remote || !!targetId && !!providerId);
  useEffect(() => {
    if (!catalogEnabled || catalogPaused || catalogKey === undefined) return;
    const controller = new AbortController();
    void readWorkspaceCatalog(controller.signal, remote && targetId && providerId ? { targetId, providerId } : undefined).then(reply => {
      if (!controller.signal.aborted) setCatalog({ key: catalogIdentity, attempt: catalogAttempt, reply });
    });
    return () => controller.abort();
  }, [catalogEnabled, catalogPaused, catalogKey, catalogIdentity, catalogAttempt, remote, targetId, providerId]);
  const currentCatalog = catalogEnabled && !catalogPaused && catalog?.key === catalogIdentity && catalog.attempt === catalogAttempt ? catalog : undefined;
  const catalogAvailability = !catalogEnabled ? remote && targetId && !providerId ? 'needsConnection' : 'unavailable' : catalogPaused ? 'paused' : !currentCatalog ? 'loading' : 'attempted';
  // Why tools and models can't load, so the hint names the real blocker and the action that clears it.
  const catalogBlocker = remote ? accessLost ? 'reconnect' as const : undefined : localCatalogBlocker;
  const catalogDestination = remote && place.kind === 'cluster' && place.target ? `${place.target.context_name} · ${place.target.service_namespace}/${place.target.service_name} · ${place.target.watched_namespace}` : 'This computer';
  const [pair, setPair] = useState<AgentPair>();
  useEffect(() => { let mounted = true; void listDocuments().then(value => { if (mounted) setEntries(value); }); return () => { mounted = false; }; }, [boundDocument, creating, pair?.documentId, agentsRevision, listAttempt]);
  const [draft, setDraft] = useState('');
  const [error, setError] = useState<string>();
  const [saveState, setSaveState] = useState<SaveState>('saved');
  // Once this agent has been edited here, the head of its editor keeps saying Saved, beside where the editing happens.
  const [editedHere, setEditedHere] = useState<string>();
  useEffect(() => { if (saveState !== 'saved') setEditedHere(boundDocument); }, [saveState, boundDocument]);
  const [pendingSoul, setPendingSoul] = useState(false);
  const pendingSoulCurrent = useRef(false);
  const [reloading, setReloading] = useState(false);
  const [sourceReloadError, setSourceReloadError] = useState(false);
  const reloadAdmitted = useRef(false);
  const reloadEpoch = useRef(0);
  const [view, setView] = useState<'Agent' | 'Try' | 'File'>('Agent');
  useEffect(() => { onView?.(view); }, [view, onView]);
  const [stale, setStale] = useState(false);
  const observePendingSoul = useCallback((pending: boolean) => { pendingSoulCurrent.current = pending; setPendingSoul(pending); if (pending) setStale(true); }, []);
  const editInstructions = () => { setView('Agent'); requestAnimationFrame(() => { const editor = document.querySelector<HTMLTextAreaElement>('.instructions-editor'); editor?.focus(); editor?.scrollIntoView?.({ block: 'center' }); }); };
  const [localRun, setLocalRun] = useState<RunSnapshot>();
  // While a Send runs or has a result, the tests card folds to its summary so the Send card stays in view.
  const [sendActive, setSendActive] = useState(false);
  const observeRun = useCallback((value: RunSnapshot | undefined) => { setLocalRun(value); onRun?.(value, boundDocument); }, [onRun, boundDocument]);
  const [sendRequest, setSendRequest] = useState(0);
  const openSend = () => { setView('Agent'); setSendRequest(value => value + 1); };
  useEffect(() => {
    if (!sendRequest) return;
    // Focus only after Agent view and the Send card have been revealed.
    const frame = requestAnimationFrame(() => { const panel = document.querySelector<HTMLElement>('.send-panel'); panel?.focus(); panel?.scrollIntoView?.({ block: 'start' }); });
    return () => cancelAnimationFrame(frame);
  }, [sendRequest]);
  // One keyboard target: the failing local result, which then offers Edit instructions.
  // Asking to fix (Fix it first, Fix in Designer) opens the folded tests card on the failure, with its Edit
  // instructions, whether it folded for a local failure or behind a Send.
  const [fixing, setFixing] = useState(false);
  useEffect(() => { setFixing(false); }, [boundDocument, localRun?.attemptId]);
  const focusLocalResult = (testId: string) => { setFixing(true); requestAnimationFrame(() => {
    const result = [...document.querySelectorAll<HTMLElement>('.designer-tests [data-result-id]')].find(node => node.dataset.resultId === testId);
    const summary = result?.querySelector<HTMLElement>('summary');
    if (summary) summary.focus(); else editInstructions();
  }); };
  const latest = useRef(''); const saved = useRef(''); const busy = useRef(false);
  const confirmed = useRef<AgentPair | undefined>(undefined);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const lineEnding = useRef('\n'); const needsCommit = useRef(false);
  const [openAttempt, setOpenAttempt] = useState(0);
  useEffect(() => {
    let mounted = true;
    const request = ++reloadEpoch.current;
    reloadAdmitted.current = false; setReloading(false); setSourceReloadError(false);
    const open = agentCall('agent_open', undefined, boundDocument);
    void open.then(value => {
      if (!mounted || request !== reloadEpoch.current) return;
      confirmed.current = value; setPair(value); setDraft(value.agent); latest.current = saved.current = value.agent;
      lineEnding.current = value.agent.includes('\r\n') ? '\r\n' : '\n'; onPair?.(value, boundDocument);
    }, () => { if (mounted && request === reloadEpoch.current) { setError('Your agent folder could not be opened. Open it again from Designer.'); onPair?.(undefined, boundDocument); } });
    return () => { mounted = false; };
  }, [onPair, boundDocument, openAttempt]);
  useEffect(() => { onSaveState?.(pendingSoul ? 'dirty' : saveState, boundDocument); }, [saveState, pendingSoul, onSaveState, boundDocument]);
  useEffect(() => { onStale?.(stale, boundDocument); }, [stale, onStale, boundDocument]);

  const flush = useCallback(async (retry = false) => {
    clearTimeout(timer.current);
    if (busy.current || pendingSoulCurrent.current) return;
    if (!retry && !needsCommit.current && latest.current === saved.current) { setSaveState('saved'); return; }
    busy.current = true; setSaveState('saving'); setError(undefined);
    try {
      do {
        const content = latest.current;
        const expectedSource = confirmed.current?.storage === 'repo' ? confirmed.current.source : undefined;
        const value = await saveAgent(content, boundDocument, expectedSource, () => mounted.current);
        if (value.agent !== content) throw Error('Save did not confirm the current file.');
        saved.current = content; confirmed.current = value; setPair(value); onPair?.(value, boundDocument);
        // Fingerprinted replies let Run distinguish older results from unsaved edits.
        if (value.source) setStale(latest.current !== content);
      } while (latest.current !== saved.current);
      needsCommit.current = false; setSaveState('saved');
    } catch (failure) { needsCommit.current = true; setSaveState('error'); setError(failure instanceof Error && failure.message === REPO_SAVE_CONFLICT ? REPO_SAVE_CONFLICT : 'Your changes could not be saved. Your draft is still here.'); }
    finally { busy.current = false; }
  }, [onPair, boundDocument]);
  useEffect(() => {
    // Resume an earlier autosave when the pending personality edit is resolved.
    if (!pendingSoul && !needsCommit.current && latest.current !== saved.current) {
      clearTimeout(timer.current); timer.current = setTimeout(() => { void flush(); }, 500);
    }
  }, [pendingSoul, flush]);
  useEffect(() => () => { clearTimeout(timer.current); reloadEpoch.current++; }, []);
  useEffect(() => {
    if (requestedDocument === boundDocument && !wantsCreate && !selectionNeeded) return;
    if (busy.current || pendingSoul || saveState === 'saving' || saveState === 'error' || selecting) return;
    if (saveState === 'dirty') { void flush(); return; }
    if (wantsCreate) { setCreating(true); setWantsCreate(false); onNewAgentHandled?.(); return; }
    // Persist only after the current draft is safe. The mounted editor survives failures.
    const next = requestedDocument;
    setSelecting(true);
    void selectDocument(next).then(() => {
      if (!mounted.current || requestedNow.current !== next) return;
      // The editor stays writable during IPC. Re-admit after any newer edit is saved.
      if (busy.current || needsCommit.current || pendingSoulCurrent.current || latest.current !== saved.current) return;
      setSelectionNeeded(false); setSelectionError(undefined);
      // Explicit Open (including this same file) is distinct from returning to the tab.
      setView('Agent');
      if (next === boundDocument) return;
      reloadEpoch.current++; reloadAdmitted.current = false; setReloading(false);
      confirmed.current = undefined; setPair(undefined); setDraft(''); latest.current = saved.current = '';
      setLocalRun(undefined); setStale(false); setError(undefined); setSelectionError(undefined);
      onPair?.(undefined, next); onRun?.(undefined, next); setBoundDocument(next); onDocument?.(next);
    }, () => {
      if (!mounted.current || requestedNow.current !== next) return;
      setSelectionError('Your agent selection could not be saved. Try choosing it again.');
      requestedNow.current = observedDocument.current = boundDocument;
      setRequestedDocument(boundDocument); setSelectionNeeded(false); onDocument?.(boundDocument);
    })
      .finally(() => { if (mounted.current) setSelecting(false); });
  }, [requestedDocument, boundDocument, wantsCreate, selectionNeeded, pendingSoul, saveState, selecting, flush, onPair, onRun, onDocument, onNewAgentHandled]);
  const handledAction = useRef<number | undefined>(undefined);
  const finishAction = () => {
    if (!actionRequest || handledAction.current === actionRequest.id) return;
    handledAction.current = actionRequest.id; onActionHandled?.(actionRequest.id);
  };
  const actionReady = !!actionRequest && actionRequest.id !== handledAction.current && active && (actionRequest.action !== 'run' || !setupPending)
    && handledOpen.current === openDocumentRequest && !selectionNeeded && !selecting && !selectionError && !creating && !wantsCreate && !reloading
    && documentId === boundDocument && actionRequest.documentId === boundDocument && pair?.documentId === boundDocument && saveState === 'saved' && !pendingSoul;
  useEffect(() => {
    if (!actionRequest || actionRequest.id === handledAction.current) return;
    if (!active || actionRequest.action === 'run' && setupPending || actionRequest.documentId !== documentId || creating || wantsCreate || selectionError || saveState === 'error' || error && !pair) { onActionRefused?.(actionRequest.id); finishAction(); return; }
    if (!actionReady) return;
    setView(actionRequest.action === 'chat' ? 'Try' : actionRequest.action === 'file' ? 'File' : 'Agent');
    if (actionRequest.action === 'send') openSend();
    if (actionRequest.action !== 'run' || pair && isTestDraft(pair.tests)) finishAction();
  });
  const edit = (value: string, rawFile = false) => {
    const content = rawFile ? value.replace(/\r\n/g, '\n').replaceAll('\n', lineEnding.current) : value;
    if (content === latest.current) return;
    latest.current = content; setDraft(content); setStale(!pair?.source || content !== saved.current); setError(undefined);
    setSaveState('dirty'); clearTimeout(timer.current);
    timer.current = setTimeout(() => { void flush(); }, 500);
  };
  async function reloadSource(prepared = false) {
    if ((reloadAdmitted.current && !prepared) || busy.current || needsCommit.current || pendingSoulCurrent.current || latest.current !== saved.current) return;
    reloadAdmitted.current = true; setReloading(true); setSourceReloadError(false);
    const request = ++reloadEpoch.current;
    const before = latest.current;
    try {
      const value = await agentCall('agent_open', undefined, boundDocument);
      // A file read must not replace edits made while it was in flight, including
      // the separate soul field whose draft is not yet in latest.current.
      if (request !== reloadEpoch.current || latest.current !== before || saved.current !== before || busy.current || needsCommit.current || pendingSoulCurrent.current) return;
      confirmed.current = value; setPair(value); setDraft(value.agent); latest.current = saved.current = value.agent;
      lineEnding.current = value.agent.includes('\r\n') ? '\r\n' : '\n';
      setStale(false); onPair?.(value, boundDocument);
    } catch (failure) {
      if (request === reloadEpoch.current) setSourceReloadError(true);
      if (request === reloadEpoch.current && !pair) {
        setError('Your agent folder could not be opened. Open it again from Designer.'); onPair?.(undefined, boundDocument);
      }
      throw failure;
    } finally { if (request === reloadEpoch.current) { reloadAdmitted.current = false; setReloading(false); } }
  }
  useEffect(() => {
    if (sampleRevision && boundDocument === SAMPLE_DOCUMENT_ID) void reloadSource(true).catch(() => { /* Keep the current draft on an unreadable refresh. */ });
  }, [sampleRevision, boundDocument]);
  const info = { ...agentInfo(draft), description: readForm(draft).description };
  const instructionsMissing = !!pair && !readForm(draft).instructions.trim();
  const savedName = useMemo(() => readAgentName(pair?.agent ?? ''), [pair?.agent]);
  const testFile = pair?.tests;
  const definitions = useMemo(() => testFile === undefined ? undefined : testDefinitions(testFile), [testFile]);
  const testDraft = !!pair && isTestDraft(pair.tests);
  const nameCounts = new Map<string, number>();
  for (const entry of entries ?? []) nameCounts.set(entry.name, (nameCounts.get(entry.name) ?? 0) + 1);
  const saveLabel = pendingSoul ? 'Unsaved changes' : { saved: '', dirty: 'Unsaved changes', saving: 'Saving…', error: 'Not saved' }[saveState];
  const sendBlocked = !pair ? error ? 'Reopen your agent before sending' : 'Wait for your agent folder to open'
    : instructionsMissing || testDraft ? 'Write instructions in Agent view and complete the test file on disk before sending.'
    : reloading ? 'Wait for your saved files to reload' : setupPending ? 'Wait for the workspace to be ready before sending'
    : saveState !== 'saved' || pendingSoul ? 'Save your changes first'
    : remote && accessLost && place.kind === 'cluster' && place.target ? `${place.target.context_name} needs reconnecting. Reconnect it in Clusters, then send.` : undefined;
  // On a cluster, Try a task runs on its chosen AI connection once the cluster is connected in this run.
  const clusterName = place.kind === 'cluster' ? place.target?.context_name : undefined;
  const chatPlace = clusterName && targetId && providerId ? { name: clusterName, targetId, providerId } : undefined;
  const pending = place.kind === 'cluster' ? place.pending : undefined;
  const remoteBlock = !remote ? undefined : !targetId ? pending ? pending.unreachable ? `Can’t reach ${pending.name}. Check your network or VPN, then try a task on it.`
      : pending.key ? `${pending.name} needs reconnecting. Reconnect it in Clusters to try a task on it.` : `Finish connecting ${pending.name} in Clusters to try a task on it.` : 'Connect this cluster in Clusters to try a task on it.'
    : accessLost ? `${clusterName} needs reconnecting. Reconnect it in Clusters to try a task on it.`
    : !providerId ? `Choose an AI connection for ${clusterName} in Clusters to try a task on it.` : undefined;
  // The model in the file, against what the connected AI offers. On this computer the catalog is the list the AI
  // connection offers (unless it was cut at 1,000), so a model outside it fails the task: Try a task and Run tests refuse
  // it up front. A cluster's catalog names only its AI connection's default, so there a task still runs, and a failure
  // names the likely reason.
  const fileModel = readForm(draft).model;
  const catalogModels = currentCatalog?.reply?.models.state === 'ready' ? currentCatalog.reply.models.items : undefined;
  const connectionModel = currentCatalog?.reply?.defaultModel ?? undefined;
  const offered = catalogModels?.find(model => model.id === fileModel);
  const usable = offered && offered.pickerEnabled !== false && offered.chatSupported !== false;
  const instead = connectionModel && connectionModel !== fileModel ? `, such as ${modelLabel(connectionModel)}` : '';
  const unofferedReason = remote || !fileModel || !catalogModels || catalogModels.length >= 1000 || usable ? undefined
    : offered ? `Bridge can’t use ${modelLabel(fileModel)} for tasks. Choose another model under It thinks with${instead}, then try again.`
    : `The connected AI doesn’t offer ${modelLabel(fileModel)}. Choose a listed model under It thinks with${instead}, then try again.`;
  const modelProblem = !fileModel ? undefined : unofferedReason ? { model: fileModel, reason: unofferedReason }
    : remote && connectionModel && fileModel !== connectionModel ? { model: fileModel, reason: `${place.kind === 'cluster' && place.target ? `${place.target.context_name}’s` : 'The cluster’s'} AI connection may not offer ${modelLabel(fileModel)}: it uses ${modelLabel(connectionModel)}. Choose that model under It thinks with, then try again.` }
    : undefined;
  const setupWaiting = workspaceWaiting ?? 'Waiting for the workspace to start.';
  const chatBlocked = !remote && !workspaceReady ? localUnavailable ?? workspaceWaiting ?? 'Waiting for the workspace to start.' : instructionsMissing ? 'Write instructions in Agent view before trying a task.' : remoteBlock ? remoteBlock
    : setupPending ? 'Connect the workspace and the AI in Clusters before trying a task.'
    : documentId !== boundDocument ? 'Wait for your agent to finish saving before switching.'
    : reloading ? 'Wait for your saved files to reload.'
    : pendingSoul ? 'Wait for your personality edit to save. Check Agent view if it needs attention.'
    : saveState !== 'saved' ? saveState === 'error' ? 'Your changes could not be saved. Try saving again in Agent view.' : 'Wait for your changes to save.'
    : unofferedReason;
  useEffect(() => { onChatBlocked?.(boundDocument, chatBlocked); }, [onChatBlocked, boundDocument, chatBlocked]);
  const testSource = pair && <Disclosure className="check-source" label={<>Test file: {pair.name ?? 'web-reader'}.agent.test.md</>}><pre className="example-source" tabIndex={0} aria-label="Test file, read-only">{pair.tests}</pre></Disclosure>;
  // The Send card is present once a cluster is chosen. Then a local failure is told there ("This computer: Failed")
  // and, like a Send in progress or settled, leaves This computer at its head line and closed test rows.
  const clusterChosen = place.kind === 'cluster' && !!place.target;
  const localFailed = !stale && localRun?.sourceCurrent !== false && localRun?.report?.verdict === 'failed';
  const testsFolded = !fixing && (sendActive || clusterChosen && localFailed);
  const sendLeads = sendActive;
  const testsSection = pair && <section key="tests" className="designer-tests" aria-label="This computer"><h2 className="section-label">This computer</h2><div className="card">
        {instructionsMissing && !testDraft && <p>Write instructions in Agent view before running tests.</p>}
        {testDraft ? <div><h3>Tests</h3><p>Your first test is incomplete. Write instructions in Agent view, then add a question and at least one assertion to the test file on disk before running tests or sending to a cluster.</p><div className="heading-actions"><Button type="button" kind="primary" disabled title="Complete your instructions and test file first">Run tests</Button><Button type="button" kind="secondary" disabled={reloading || pendingSoul || saveState !== 'saved'} title={pendingSoul || saveState !== 'saved' ? 'Wait for your changes to save before reloading.' : undefined} onClick={() => { void reloadSource().catch(() => undefined); }}>{reloading ? 'Reloading…' : 'Reload saved files'}</Button></div><p className="muted">Complete your instructions and test file first</p>{sourceReloadError && <p role="alert">Your saved files could not be read. Your current instructions are kept. Try reloading again.</p>}{testSource}</div>
          : setupPending ? <div><h3>Tests</h3><span className="coming-control" tabIndex={0} role="group" aria-label={`Run tests: ${setupWaiting}`}><Button type="button" kind="secondary" className="action-spaced" disabled>Run tests</Button><span className="control-tip" aria-hidden="true">{setupWaiting}</span></span><p className="muted">{setupWaiting}</p>{onChooseCluster && <Button type="button" kind="primary" onClick={onChooseCluster}>Go to Clusters</Button>}</div>
          : <Run tests={pair.tests} workspaceReady={workspaceReady} unavailable={localUnavailable ?? workspaceWaiting} onChooseCluster={onChooseCluster} onEditInstructions={editInstructions} documentId={boundDocument} source={pair.source} onSnapshot={observeRun} blocked={instructionsMissing || pendingSoul || saveState !== 'saved' || !!unofferedReason} blockedReason={unofferedReason} stale={stale} collapsed={testsFolded} details={view === 'File'} saveLabel={saveLabel} startRequest={actionReady && view === 'Agent' && actionRequest?.action === 'run' ? actionRequest.id : undefined} onStartRequestHandled={finishAction} onStart={() => { if (latest.current === draft) setStale(false); }} />}
        {/* Run shows the test list and test file itself; this copy is only for the not-ready state. */}
        {setupPending && !testDraft && <><DesignerTests definitions={definitions} stale={false} /><Details hint="Test file">{testSource}</Details></>}
      </div></section>;
  const checksSection = pair && <section key="checks" className="designer-checks" aria-label="Team cluster">
        <Send documentId={boundDocument} place={place} source={pair.source} model={readForm(draft).model} agentName={savedName ?? pair.name} testCount={definitions?.length} onFixInDesigner={() => { setFixing(true); editInstructions(); }} local={localRun} stale={stale} blocked={sendBlocked} onSeeInOverview={onSeeInOverview} startSend={startSend} onFixLocal={focusLocalResult} onChooseCluster={onChooseCluster} onReloadSource={reloadSource} onActivity={setSendActive} />
      </section>;
  return <>
    {creating && <NewAgent active={active} onRegistered={() => { if (onRegistered) onRegistered(); else if (mounted.current) setListAttempt(value => value + 1); }} model={currentCatalog?.reply?.defaultModel ?? undefined} onCreated={async id => {
      setCreating(false); setView('Agent'); requestDocument(id);
    }} onCancel={() => { setCreating(false); requestAnimationFrame(() => document.querySelector<HTMLButtonElement>('.new-agent-entry')?.focus()); }} />}
    <section className="designer" hidden={creating} aria-labelledby={active && !creating ? 'page-title' : undefined}>
    <div className="page-heading designer-heading">
      <div className="agent-heading-copy"><h1 className={info.name ? 'agent-name' : undefined} id={active && !creating ? 'page-title' : undefined}>{info.name ?? (pair ? 'Agent file' : 'Designer')}</h1>{view === 'Try' ? <p className="muted">Try a task on {chatPlace?.name ?? 'this computer'} before you rely on it.</p> : info.description ? <p className="muted">{info.description}</p> : pair && <p className="muted">No description in the agent file.</p>}</div>
      <div className="heading-actions">
        <div className="view-switch" role="group" aria-label="Designer view" onKeyDown={rovingKeyDown}>
          <button type="button" aria-pressed={view === 'Agent'} data-label="Agent" tabIndex={rovingIndex(view === 'Agent', true, true)} onClick={() => setView('Agent')}>Agent</button>
          <button type="button" aria-pressed={view === 'Try'} data-label="Try a task" tabIndex={rovingIndex(view === 'Try', true, false)} disabled={!pair} title={!pair ? 'Wait for your agent folder to open' : undefined} onClick={() => setView('Try')}>Try a task</button>
          <button type="button" aria-pressed={view === 'File'} data-label="File" tabIndex={rovingIndex(view === 'File', true, false)} disabled={!pair} title={!pair ? 'Wait for your agent folder to open' : undefined} onClick={() => setView('File')}>File</button>
        </div>
        <label className="agent-selector"><span className="sr-only">Agent</span><select className="field" disabled={!entries || selecting} title={!entries ? 'Reading your agents' : selecting ? 'Opening your agent' : undefined} value={boundDocument} onChange={event => { setSelectionError(undefined); setWantsCreate(false); onNewAgentHandled?.(); requestDocument(event.target.value); }}>
          {!entries?.some(entry => entry.id === boundDocument) && <option value={boundDocument}>{pair?.name ?? 'Current agent'}</option>}
          {entries?.map(entry => <option key={entry.id} value={entry.id}>{entry.name}{(nameCounts.get(entry.name) ?? 0) > 1 ? ` (${entry.path ?? 'location unavailable'})` : ''}{entry.available ? '' : ' (unavailable)'}</option>)}
        </select></label>
        <Button type="button" kind="secondary" className="new-agent-entry" onClick={() => setWantsCreate(true)}>New agent</Button>
        {actions}
      </div>
    </div>
    {selectionError && <p role="alert">{selectionError}</p>}
    {!pair ? error ? <div className="designer-file card"><div className="alert alert-failed"><p role="alert" className="alert-title">{error}</p></div><div className="heading-actions"><Button type="button" kind="primary" onClick={() => { setError(undefined); requestDocument(boundDocument); setOpenAttempt(value => value + 1); }}>Try opening again</Button></div></div> : <div className="designer-file card designer-skeleton" role="status" aria-label="Opening your agent" aria-busy="true"><span className="sr-only">Opening your agent…</span><div aria-hidden="true"><div className="skeleton-field skeleton-prompt" /><div className="skeleton-field" /><div className="skeleton-field" /><div className="skeleton-field" /></div></div> : <>
      <div className="designer-work">
      <div className="designer-editing">
      <div className="file-toolbar"><h2 className={view === 'File' ? 'section-label file-name' : 'section-label'}>{view === 'File' ? `${pair.name ?? 'web-reader'}.agent.md` : 'Instructions and settings'}</h2>{!error && <span className="muted" role="status">{saveLabel || (editedHere === boundDocument ? 'Saved' : '')}</span>}</div>
      {error && <div className="save-error"><div className="alert alert-failed"><p role="alert" className="alert-title">{error}</p></div><div className="save-error-actions"><Button kind="primary" type="button" onClick={() => { void flush(true); }}>Try saving again</Button><span className="save-state" role="status">{saveLabel}</span></div></div>}
      <div className="designer-file card">
        {view === 'File' ? <>
          <FileLocation path={pair.path} documentId={boundDocument} />
          <p className="muted" id="file-hint">The --- block contains your agent’s name, model and tools. Instructions follow it. Your edits save automatically.</p>
          <FileEditor value={draft} onChange={value => edit(value, true)} onSave={() => { void flush(); }} />
        </> : null}
        <div hidden={view === 'File'}>
          <AgentParts source={draft} path={pair.path} documentId={boundDocument} readOnly={false} setupPending={setupPending} catalog={currentCatalog?.reply} catalogLoading={catalogAvailability === 'loading'} catalogBlocker={catalogBlocker} catalogAvailability={catalogAvailability} catalogDestination={catalogDestination} remote={remote} localUnavailable={!!localUnavailable} trying={view === 'Try'} onPendingEdit={observePendingSoul} onChange={edit} />
          {currentCatalog && (!currentCatalog.reply || currentCatalog.reply.models.state === 'unavailable' || currentCatalog.reply.tools.state === 'unavailable') && <Button type="button" kind="secondary" onClick={() => setCatalogAttempt(attempt => attempt + 1)}>Refresh tools and models</Button>}
        </div>
        {pair.storage && view !== 'Try' && <p className="muted">{storageCopy[pair.storage]}</p>}
      </div>
      </div>
      <section className="designer-try" hidden={view !== 'Try'} aria-labelledby={`try-title-${boundDocument}`}>
        <div className="file-toolbar"><h2 className="section-label" id={`try-title-${boundDocument}`}>Try a task</h2></div>
        <TryTask key={boundDocument} documentId={boundDocument} agentName={savedName ?? pair.name ?? 'your agent'} model={readForm(draft).model ?? currentCatalog?.reply?.defaultModel ?? undefined} modelProblem={modelProblem} blocked={chatBlocked} place={chatPlace} archivePlace={historyPlace(place)} active={active && !creating && view === 'Try'} />
      </section>
      <div className="designer-side" hidden={view === 'Try'}>
      {/* While a Send runs or has a result, Team cluster leads and This computer folds to its head line. Keys keep
          each card's state when they swap places. */}
      {(sendLeads ? [checksSection, testsSection] : [testsSection, checksSection])}
      </div>

      </div>
    </>}
    {!pair && (remote || error && isTauri()) && <div className="designer-checks"><SendHistory revision={boundDocument} /></div>}
  </section></>;
}
