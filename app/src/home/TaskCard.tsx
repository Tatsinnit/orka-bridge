import { useContext, useEffect, useId, useRef, useState } from 'react';
import { Button } from '../components/Button';
import { type Status, StatusIcon, StatusPill } from '../components/DesignSystem';
import { agentCall } from '../designer/agent-api';
import { readForm } from '../designer/agent-form';
import { builtInTools } from '../designer/built-in-tools';
import { historySaveWarning } from '../components/ConversationHistory';
import { type ChatPlace, type ChatSnapshot, type ChatTurn, snapshotErrorMessage } from '../designer/chat-api';
import type { AgentEntry } from '../designer/documents-api';
import { testDefinitions } from '../designer/test-definitions';
import { duration } from '../designer/TryTask';
import { useTurn } from '../designer/use-turn';
import type { TaskProposal } from './cards';
import { type CardRecord, ConversationKey, type TaskOutcome, type TaskRun, useCardUpdate } from './conversation-store';

// A proposed task runs exactly as Try a task does: one new conversation on the chosen saved agent, on the selected
// place. The card then follows that Task: Pending, Scheduled, Running, Finalizing, then how it ended.
const steps = ['Pending', 'Scheduled', 'Running', 'Finalizing'] as const;
function stepIndex(phase: string) {
  if (['', 'Pending', 'Queued'].includes(phase)) return 0;
  if (phase === 'Scheduled') return 1;
  if (['Running', 'WaitingForInput', 'InputRequired'].includes(phase)) return 2;
  if (phase === 'Finalizing') return 3;
  return -1;
}
type Ending = 'Running' | 'Succeeded' | 'Failed' | 'Cancelled' | 'StopRequested' | 'NotCreated' | 'Unknown';
// `stopped` means Orka accepted the stop, not that the Task's work ended: only a phase Orka reported says how it ended.
export function ending(outcome: TaskOutcome | undefined, live: boolean): Ending {
  if (!outcome || live) return 'Running';
  if (outcome.notCreated !== undefined) return 'NotCreated';
  if (outcome.phase === 'Cancelled') return 'Cancelled';
  if (outcome.phase === 'Succeeded') return 'Succeeded';
  if (outcome.phase === 'Failed') return 'Failed';
  if (outcome.stopped) return 'StopRequested';
  return 'Unknown';
}
const pill: Record<Ending, [Status, string]> = {
  Running: ['running', 'Running'], Succeeded: ['passed', 'Succeeded'], Failed: ['failed', 'Failed'], Cancelled: ['stale', 'Cancelled'], StopRequested: ['stale', 'Stop requested'],
  NotCreated: ['failed', 'Not created'], Unknown: ['stale', 'Result unknown'],
};
// The words Bridge says above the card once the task exists. They describe the Task, not the Navigator's view of it.
// `where` is the cluster it was created on, or undefined for this computer.
export function runLine(end: Ending, where?: string) {
  const on = where ?? 'this computer';
  return {
    Running: `Created. It is running on ${on}.`,
    Succeeded: `Created. It ran on ${on} and finished.`,
    Failed: 'It failed. Your agent file and its test results are unchanged.',
    Cancelled: 'Stopped.',
    StopRequested: 'Stop requested. Bridge couldn’t confirm it stopped.',
    NotCreated: `It wasn’t created on ${on}. Nothing ran.`,
    Unknown: 'Created. Bridge could not confirm how it ended.',
  }[end];
}
// Where the Navigator's tasks run: the selected cluster with its AI connection, or this computer when absent.
// `conversation` is the place's stable identity (context, Orka service, watched namespace, AI connection name): the
// opaque ids change each time the cluster is connected again in this run, the conversation does not.
export type TaskPlace = ChatPlace & { name: string; conversation?: string };

function Phases({ outcome, end }: { outcome: TaskOutcome; end: Ending }) {
  const at = end === 'Running' ? Math.max(stepIndex(outcome.phase), 0) : end === 'Succeeded' ? steps.length : outcome.reached;
  const final = end === 'Running' || end === 'Unknown' || end === 'StopRequested' ? 'Succeeded' : end;
  return <ol className="nav-phases" aria-label="Phases">
    {steps.map((step, index) => <li key={step} className={index < at ? 'nav-step-done' : index > at ? 'nav-step-waiting' : undefined}>
      <StatusIcon state={index < at ? 'passed' : index === at ? 'running' : 'not-started'} />{step}
    </li>)}
    <li className={end === 'Succeeded' ? undefined : 'nav-step-waiting'}><StatusIcon state={end === 'Succeeded' ? 'passed' : 'not-started'} />{final}</li>
  </ol>;
}

function toolNames(tools: ChatTurn['tools']) { return [...new Set(tools.map(tool => tool.name))]; }
function UsedTools({ names }: { names: string[] }) {
  return <>{names.map((name, index) => <span key={name}>{index ? ', ' : 'Used '}{Object.hasOwn(builtInTools, name) && <>{builtInTools[name]} </>}<code>{name}</code></span>)}</>;
}

// The saved agent's description and first test title, as the proposal shows them, and whether it has instructions.
function useAgentFacts(documentId: string | undefined) {
  const [facts, setFacts] = useState<{ id: string; description?: string; test?: string; noInstructions?: boolean }>();
  useEffect(() => {
    if (!documentId) return;
    let live = true;
    void agentCall('agent_open', undefined, documentId).then(pair => {
      const form = readForm(pair.agent);
      if (live) setFacts({ id: documentId, description: form.description || undefined, test: testDefinitions(pair.tests)?.find(test => test.title)?.title, noInstructions: !form.instructions.trim() });
    }, () => { if (live) setFacts({ id: documentId }); });
    return () => { live = false; };
  }, [documentId]);
  return facts?.id === documentId ? facts : undefined;
}

type Props = {
  cardKey: string; proposal: TaskProposal; record: CardRecord; actionable: boolean; agents: AgentEntry[];
  // Designer's reason an agent can't take a task now, such as unsaved edits; the task runs the saved file.
  blockedFor?: (documentId: string) => string | undefined; onOpenAgent: (documentId: string) => void; onAsk: (message: string) => void;
  place?: TaskPlace;
};
export default function TaskCard(props: Props) {
  const { record } = props;
  if (record.status === 'created' && record.task) {
    return record.task.outcome ? <TaskRunCard {...props} run={record.task} /> : <LiveTaskRun {...props} run={record.task} />;
  }
  if (record.status === 'editing' && props.actionable) return <EditTask {...props} />;
  return <ProposedTask {...props} />;
}

// A proposal names an agent; a name that more than one saved agent has is not a choice, so it runs none until one
// is chosen by Edit, which keeps that agent's document id.
function chosenAgent(agents: AgentEntry[], name: string, id?: string) {
  if (id) return { agent: agents.find(agent => agent.id === id), ambiguous: false };
  const named = agents.filter(agent => agent.name === name);
  return { agent: named.length === 1 ? named[0] : undefined, ambiguous: named.length > 1 };
}
// Where a saved agent is kept, when its name alone doesn't tell it apart (as Designer's picker says it).
function located(agents: AgentEntry[], agent: AgentEntry) {
  return agents.filter(other => other.name === agent.name).length > 1 ? ` (${agent.path ?? 'location unavailable'})` : '';
}
const noInstructions = 'Write instructions in Agent view before trying a task.';

function ProposedTask({ cardKey, proposal, record, actionable, agents, blockedFor, onAsk, place }: Props) {
  const { agent, ambiguous } = chosenAgent(agents, proposal.agent, record.agentId);
  const facts = useAgentFacts(agent?.id);
  const open = actionable && record.status === 'proposed';
  const reason = ambiguous ? `More than one saved agent is named ${proposal.agent}. Choose one with Edit.`
    : !agent ? `${proposal.agent} is not one of your saved agents. Choose one with Edit.` : facts?.noInstructions ? noInstructions : blockedFor?.(agent.id);
  const [error, setError] = useState<string>();
  const update = useCardUpdate(cardKey);
  return <article className="card nav-card" aria-label="Proposed task">
    <header className="nav-card-head"><h3 className="section-label">Proposed task</h3><StatusPill state="not-started">Not created</StatusPill></header>
    <dl className="nav-rows">
      <div><dt>Agent</dt><dd>{agent ? <><code>{agent.name}</code>{located(agents, agent)}{facts?.description && <> · {facts.description}</>}</> : <><code>{proposal.agent}</code> · {ambiguous ? 'more than one saved agent' : 'not found'}</>}</dd></div>
      <div><dt>Task</dt><dd className="nav-task-text">{proposal.task}</dd></div>
      <div><dt>Runs on</dt><dd>{place?.name ?? 'This computer'}</dd></div>
      {facts?.test && <div><dt>Checked by</dt><dd>the agent’s test: {facts.test}</dd></div>}
    </dl>
    {error && <div className="alert alert-failed"><p className="alert-title" role="alert">{error}</p></div>}
    {open && <div className="nav-actions">
      <CreateTask documentId={agent?.id} message={proposal.task} reason={reason} cardKey={cardKey} agentName={agent?.name} onError={setError} place={place} sending={!!record.sending} />
      <Button type="button" kind="secondary" disabled={!!record.sending} onClick={() => update(current => ({ ...current, status: 'editing' }))}>Edit</Button>
      <Button type="button" kind="quiet" disabled={!!record.sending} onClick={() => { update(current => ({ ...current, status: 'dismissed' })); onAsk('Just answer here, without creating a task.'); }}>Just answer here</Button>
    </div>}
    {open && reason && <p className="muted nav-reason">{reason}</p>}
  </article>;
}

type Kind = 'primary' | 'secondary' | 'quiet';
// Create task starts the Task the way Try a task does: a fresh conversation on that agent, then one message.
function CreateTask({ documentId, message, reason, cardKey, agentName, onError, label = 'Create task', kind = 'primary', place, sending = false }: {
  documentId?: string; message: string; reason?: string; cardKey: string; agentName?: string; onError: (message?: string) => void;
  label?: string; kind?: Kind; place?: TaskPlace; sending?: boolean;
}) {
  if (!documentId || !agentName) return <Button type="button" kind={kind} disabled title={reason}>{label}</Button>;
  return <CreateTaskOn documentId={documentId} message={message} reason={reason} cardKey={cardKey} agentName={agentName} onError={onError} label={label} kind={kind} place={place} sending={sending} />;
}
function CreateTaskOn({ documentId, message, reason, cardKey, agentName, onError, label, kind, place, sending }: {
  documentId: string; message: string; reason?: string; cardKey: string; agentName: string; onError: (message?: string) => void; label: string; kind: Kind;
  place?: TaskPlace; sending: boolean;
}) {
  const { snapshot, act, command, error, pending } = useTurn(documentId, reason, { place: place && { targetId: place.targetId, providerId: place.providerId } });
  const update = useCardUpdate(cardKey);
  const conversation = useContext(ConversationKey);
  const busy = sending || !snapshot || snapshot.busy || !!command || !snapshot.canSend && snapshot.state !== 'contextUnavailable';
  const why = reason ?? (busy ? 'Wait for this agent’s current task or test to finish.' : undefined);
  useEffect(() => { onError(error?.message); }, [error, onError]);
  const create = async () => {
    if (why) return;
    const requestedAt = Date.now();
    if (await act('agent_chat_new') !== true) return;
    const waiting = pending.current;
    const sent = act('agent_chat_send', message);
    // The hook records a send as pending when it dispatches it; without a new record nothing was sent.
    const submitted = pending.current;
    if (!submitted || submitted === waiting) return;
    // Recorded before the reply is awaited, outside the hook: a card that leaves the page drops its hook and that reply,
    // not this record, so the card never offers Create task for this send again.
    update(current => ({ ...current, sending: true }));
    const result = await sent;
    // Refused: nothing was created, and the card offers Create task again with why.
    if (result === false && !submitted.uncertain) { update(current => ({ ...current, sending: undefined })); return; }
    // A lost reply, or one dropped with the card that sent it, may still have created the Task: the card follows it
    // rather than offer Create task again.
    const unconfirmed = result !== true;
    const identity = { turn: submitted.count, ...(submitted.attempts !== undefined && { attempt: submitted.attempts + 1 }) };
    update(current => ({ ...current, sending: undefined, status: 'created', task: { documentId, agent: agentName, message, requestedAt, ...identity, conversation, ...(place && { where: place.name }), ...(unconfirmed && { unconfirmed: true as const }) } }));
  };
  return <Button type="button" kind={kind} disabled={!!why} aria-busy={command || sending ? 'true' : undefined} title={why} onClick={() => { void create(); }}>{label}</Button>;
}

function EditTask({ cardKey, proposal, record, agents, place }: Props) {
  const id = useId();
  const [agentId, setAgentId] = useState(chosenAgent(agents, proposal.agent, record.agentId).agent?.id ?? '');
  const [task, setTask] = useState(proposal.task);
  const update = useCardUpdate(cardKey);
  const chosen = agents.find(agent => agent.id === agentId);
  const facts = useAgentFacts(chosen?.id);
  const valid = !!chosen && task.trim().length > 0 && task.length <= 4000;
  return <article className="card card-editing nav-card" aria-label="Proposed task">
    <header className="nav-card-head"><h3 className="section-label">Proposed task</h3><StatusPill state="running">Editing</StatusPill></header>
    <div className="nav-edit-grid">
      <label className="nav-field" htmlFor={`${id}-agent`}><span>Agent</span>
        <select id={`${id}-agent`} className="field nav-mono" value={agentId} onChange={event => setAgentId(event.target.value)}>
          {!chosen && <option value="">Choose an agent</option>}
          {agents.map(agent => <option key={agent.id} value={agent.id}>{agent.name}{located(agents, agent)}</option>)}
        </select>
      </label>
      <label className="nav-field" htmlFor={`${id}-place`}><span>Runs on</span>
        <select id={`${id}-place`} className="field" defaultValue="selected" title="Tasks from the Navigator run where the Navigator does: the place selected in Clusters."><option value="selected">{place?.name ?? 'This computer'}</option></select>
      </label>
    </div>
    <label className="nav-field" htmlFor={`${id}-task`}><span>Task</span>
      <textarea id={`${id}-task`} className="field" rows={3} value={task} onChange={event => setTask(event.target.value)} />
    </label>
    {facts?.test && <p className="muted nav-reason">Checked by the agent’s test: {facts.test}</p>}
    <div className="nav-actions">
      <Button type="button" kind="primary" disabled={!valid} onClick={() => update(current => ({ ...current, status: 'proposed', agentId: chosen!.id, edited: { kind: 'task', agent: chosen!.name, task } }))}>Save changes</Button>
      <Button type="button" kind="secondary" onClick={() => update(current => ({ ...current, status: 'proposed' }))}>Discard changes</Button>
    </div>
  </article>;
}

// A task is followed, stopped and reconnected only in the conversation it was created in, on that place: never on
// this computer for a cluster's task. The selected place's ids are used, so reconnecting the same place keeps it.
function LiveTaskRun(props: Props & { run: TaskRun }) {
  const conversation = useContext(ConversationKey);
  if (props.run.conversation !== conversation) return <ElsewhereTaskRun run={props.run} />;
  return <FollowTaskRun {...props} />;
}
function ElsewhereTaskRun({ run }: { run: TaskRun }) {
  const where = run.where ?? 'this computer';
  return <article className="card nav-card" aria-label={`Task ${run.agent}: On ${where}`}>
    <header className="nav-card-head"><h3 className="section-label">Task <b className="nav-agent-name">{run.agent}</b></h3><StatusPill state="not-started">On {where}</StatusPill></header>
    <p className="nav-card-section">This task was created on {where}. Choose {where} in the Orka switcher to follow or stop it; nothing here acts on it.</p>
  </article>;
}
// The card's own send in its native conversation. Its turn is the one at the count it was sent at, carrying its message;
// a turn anywhere else, even one with the same message, is another send's. Native acts on the newest turn only, so the
// conversation's work is this send's while its turn is the newest, or, before it shows, while no other send has arrived.
function followedSend(run: TaskRun, snapshot: ChatSnapshot | undefined) {
  const turns = snapshot?.versions.flatMap(version => version.turns) ?? [];
  // Replies from before native counted sends leave the count out; then only the turn's place identifies it.
  const counted = run.attempt !== undefined && snapshot?.attempts !== undefined ? { now: snapshot.attempts, sent: run.attempt } : undefined;
  // Fewer sends than this one's, once its reply confirmed it: the conversation it went to was replaced (a new workspace).
  const replaced = !run.unconfirmed && !!counted && counted.now < counted.sent;
  const at = replaced ? undefined : turns[run.turn];
  const turn = at?.message === run.message ? at : undefined;
  const newest = !!turn && turn === turns.at(-1);
  const ours = newest || !turn && !replaced && turns.length <= run.turn && (!counted || counted.now === counted.sent);
  const idle = !!snapshot && !snapshot.busy;
  // Native ended the send before its Task existed: it counted the send and its turn's place stayed empty once idle (a
  // refused preflight) or went to another send; or the turn holds no Task and native says why it refused.
  const notCreated = !replaced && !!snapshot && (!turn
    ? !!counted && counted.now >= counted.sent && (idle || turns.length > run.turn)
    : newest && idle && snapshot.state === 'ready' && snapshot.error !== null && turn.phase === '' && turn.answer === null && !turn.terminationUnconfirmed);
  // Native's reason belongs to this send only while no other send has reached the conversation since.
  const reason = notCreated && (!counted || counted.now === counted.sent) ? snapshotErrorMessage(snapshot) : undefined;
  // Native no longer works on its newest turn: what it shows is how it ended.
  const released = newest && idle && ['ready', 'contextUnavailable'].includes(snapshot.state);
  return { turn, newest, replaced, ours, notCreated, reason, released };
}
// Follows the agent's conversation until the Task this card created settles, then keeps how it ended.
function FollowTaskRun(props: Props & { run: TaskRun }) {
  const { run, cardKey, blockedFor, place } = props;
  const { snapshot, act, command, error } = useTurn(run.documentId, blockedFor?.(run.documentId), { place: place && { targetId: place.targetId, providerId: place.providerId } });
  const reached = useRef(0);
  const update = useCardUpdate(cardKey);
  const { turn, newest, replaced, ours, notCreated, reason, released } = followedSend(run, snapshot);
  // Seen on the place: the lost reply's Task exists after all.
  useEffect(() => {
    if (run.unconfirmed && turn) update(current => current.task?.unconfirmed ? { ...current, task: { ...current.task, unconfirmed: undefined } } : current);
  });
  const live = !!snapshot && ours && (snapshot.busy || snapshot.state === 'working');
  // A Task that used a tool or answered was running, even when a poll never caught that phase.
  if (turn) reached.current = Math.max(reached.current, stepIndex(turn.phase), turn.tools.length || turn.answer ? 2 : 0);
  const waiting: TaskOutcome = { phase: '', answer: null, tools: [], startedAt: run.requestedAt, finishedAt: null, stopped: false, reached: 0 };
  const outcome: TaskOutcome | undefined = notCreated ? { ...waiting, notCreated: reason ?? '' }
    : turn ? { phase: turn.phase, answer: turn.answer, tools: toolNames(turn.tools), startedAt: turn.startedAt, finishedAt: turn.finishedAt, stopped: turn.terminationUnconfirmed, reached: Math.max(reached.current, 0), historySaveFailed: turn.historySaveFailed }
    : replaced ? waiting : undefined;
  // Settled once its Task ended, or once native follows it no more: it ended before its Task existed, native released
  // its turn, a newer send's turn is the newest so this one stays as last seen, or the conversation was replaced.
  const settled = !!snapshot && (replaced || notCreated || !!turn && (!newest || !live && !snapshot.busy && (released || ['Succeeded', 'Failed', 'Cancelled'].includes(turn.phase) || turn.terminationUnconfirmed || turn.answer !== null)));
  useEffect(() => {
    if (settled && outcome) update(current => current.task && !current.task.outcome ? { ...current, task: { ...current.task, outcome, unconfirmed: undefined } } : current);
  });
  if (run.unconfirmed && !turn && !notCreated) return <UnconfirmedTaskRun run={run} onOpenAgent={props.onOpenAgent} />;
  const held = ours && !!snapshot && !snapshot.busy && ['observationLost', 'stopUnconfirmed'].includes(snapshot.state);
  // Stop and Reconnect act on the conversation's newest turn, so they are offered only while that work is this card's.
  return <TaskRunCard {...props} run={{ ...run, outcome: outcome ?? waiting }} live={!settled}
    stopping={command === 'agent_chat_stop' || snapshot?.state === 'requestingStop'}
    onStop={ours ? () => { void act('agent_chat_stop'); } : undefined} onReconnect={held ? () => { void act('agent_chat_reconnect'); } : undefined} error={error?.message} />;
}

function UnconfirmedTaskRun({ run, onOpenAgent }: { run: TaskRun; onOpenAgent: (documentId: string) => void }) {
  const where = run.where ?? 'this computer';
  return <article className="card nav-card" aria-label={`Task ${run.agent}: Not confirmed`}>
    <header className="nav-card-head"><h3 className="section-label">Task <b className="nav-agent-name">{run.agent}</b></h3><StatusPill state="stale">Not confirmed</StatusPill></header>
    <p className="nav-card-section">Bridge couldn’t confirm this task was created on {where}. It isn’t created again from this card, and it shows here as soon as {where} reports it.</p>
    <div className="nav-actions"><Button type="button" kind="secondary" onClick={() => onOpenAgent(run.documentId)}>See in Designer</Button></div>
  </article>;
}

function TaskRunCard({ cardKey, record, run, live = false, stopping, onStop, onReconnect, error, blockedFor, onOpenAgent, place }: Props & {
  run: TaskRun & { outcome?: TaskOutcome }; live?: boolean; stopping?: boolean; onStop?: () => void; onReconnect?: () => void; error?: string;
}) {
  const outcome = run.outcome!;
  const blocked = blockedFor?.(run.documentId);
  const end = ending(outcome, live);
  const [state, word] = pill[end];
  const [failure, setFailure] = useState<string>();
  const took = outcome.startedAt > 0 ? duration((outcome.finishedAt ?? Date.now()) - outcome.startedAt) : undefined;
  const plain = !!outcome.answer && !/\s/.test(outcome.answer.trim()) && outcome.answer.trim().length <= 200;
  return <article className="card nav-card" aria-label={`Task ${run.agent}: ${word}`}>
    <header className="nav-card-head"><h3 className="section-label">Task <b className="nav-agent-name">{run.agent}</b></h3><StatusPill state={state}>{word}</StatusPill></header>
    {end !== 'NotCreated' && <Phases outcome={outcome} end={end} />}
    {end === 'Running' && <div className="nav-card-section">
      <h4 className="section-label">So far</h4>
      {outcome.tools.length ? <p><UsedTools names={outcome.tools} /></p> : <p className="muted">No tools used yet.</p>}
      <p className="muted">{stopping ? 'Stopping…' : `Running for ${took ?? 'a moment'} on ${run.where ?? 'this computer'}`}</p>
    </div>}
    {end === 'Succeeded' && <div className="nav-card-section">
      <h4 className="section-label">Result</h4>
      {outcome.answer ? <p className={plain ? 'nav-result-value' : 'reading nav-result-text'}>{outcome.answer}</p> : <p className="muted">No answer was received.</p>}
      {!!outcome.tools.length && <p className="muted"><UsedTools names={outcome.tools} /></p>}
    </div>}
    {end === 'Failed' && <div className="alert alert-failed" role="alert"><p className="alert-title">The task failed while running.</p><p>{outcome.answer?.trim() || 'The agent stopped without answering.'}</p></div>}
    {end === 'NotCreated' && <div className="alert alert-failed" role="alert"><p className="alert-title">The task wasn’t created.</p>{outcome.notCreated && <p>{outcome.notCreated}</p>}</div>}
    {end === 'Cancelled' && <p className="nav-card-section">You stopped this task{took ? ` after ${took}` : ''}. Orka was asked to stop it; a step already taken is not undone.</p>}
    {end === 'StopRequested' && <p className="nav-card-section">Stop requested{took ? ` after ${took}` : ''}. Orka accepted it, but Bridge couldn’t confirm the task stopped running; a step already taken is not undone.</p>}
    {end === 'Unknown' && <p className="nav-card-section">Bridge could not confirm how this task ended. Open the agent’s Try a task view to check.</p>}
    {!live && outcome.historySaveFailed && <p role="alert">{historySaveWarning}</p>}
    {(error || failure) && <div className="alert alert-failed"><p className="alert-title" role="alert">{error ?? failure}</p></div>}
    <div className="nav-actions">
      {end === 'Running' && <>
        <Button type="button" kind="secondary" disabled={stopping || !onStop} onClick={onStop}>Stop task</Button>
        {onReconnect && <Button type="button" kind="secondary" onClick={onReconnect}>Reconnect</Button>}
        <Button type="button" kind="quiet" onClick={() => onOpenAgent(run.documentId)}>See in Designer</Button>
      </>}
      {end === 'Succeeded' && <>
        <Button type="button" kind="secondary" onClick={() => onOpenAgent(run.documentId)}>See in Designer</Button>
        <Rerun cardKey={cardKey} run={run} blocked={blocked} kind="quiet" label="Run again" onError={setFailure} place={place} sending={!!record.sending} />
      </>}
      {(end === 'Failed' || end === 'NotCreated') && <>
        <Rerun cardKey={cardKey} run={run} blocked={blocked} kind="primary" label="Try again" onError={setFailure} place={place} sending={!!record.sending} />
        <Button type="button" kind="secondary" onClick={() => onOpenAgent(run.documentId)}>Open {run.agent}</Button>
      </>}
      {(end === 'Cancelled' || end === 'StopRequested' || end === 'Unknown') && <>
        <Rerun cardKey={cardKey} run={run} blocked={blocked} kind="secondary" label="Run again" onError={setFailure} place={place} sending={!!record.sending} />
        <Button type="button" kind="quiet" onClick={() => onOpenAgent(run.documentId)}>See in Designer</Button>
      </>}
    </div>
  </article>;
}

// Running again replaces this card's Task with a new one on the same agent and message.
// It runs on the selected place, which may differ from where the first one ran.
function Rerun({ cardKey, run, blocked, kind, label, onError, place, sending }: { cardKey: string; run: TaskRun; blocked?: string; kind: Kind; label: string; onError: (message?: string) => void; place?: TaskPlace; sending: boolean }) {
  return <CreateTask documentId={run.documentId} message={run.message} reason={blocked} cardKey={cardKey} agentName={run.agent} onError={onError} label={label} kind={kind} place={place} sending={sending} />;
}
