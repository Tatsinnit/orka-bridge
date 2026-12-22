import type { Status } from '../components/DesignSystem';
import { sameSource } from '../designer/agent-api';
import { unavailableCopy } from '../setup/availability';
import type { LiveAgents, Observation, Place, Places, SavedFile, SavedFiles } from './api';

export type CardAction = { id: 'open' | 'chat' | 'run' };
export type Detail = { label: string; value: string; copy?: boolean };
export type Card = {
  key: string; groupKey: string; agentKey: string; title: string; place: string; subject: string;
  status?: Status; pill?: string; testedAt?: number; description: string;
  // `agent`: the Agent's name on the cluster, which tells apart two Sends of one file to the same place.
  meta: { tests?: string; agent?: string };
  documentId?: string; remote: boolean; actions: CardAction[]; details: Detail[];
};
export type Note = { text: string; seen?: number; check?: boolean; clusters?: boolean; /** Says only that the list is empty, which the empty Overview already says. */ empty?: boolean };
export type Group = { key: string; title: string; sub?: string; description?: string; count?: number; notes: Note[]; cards: Card[] };
export type CompleteAgents = LiveAgents & { state: 'complete'; installation: string; observedAt: number };
export type Inputs = {
  files?: SavedFiles; filesStale: boolean; finals: Map<string, Observation>;
  live?: LiveAgents; observed?: CompleteAgents; pending: boolean; activeDocumentId?: string;
  places?: Places; placeError: boolean; chat: boolean; run: boolean; workspaceNote?: string; localUnavailable?: boolean;
};
export type Built = ReturnType<typeof buildCards>;

const exact = (...parts: string[]) => JSON.stringify(parts);
const absolute = (ms: number) => new Date(ms).toLocaleString();
const sourceKey = (s: { agent: string; tests: string }) => `${s.agent}/${s.tests}`;
const fileTitle = (f: SavedFile) => f.summary?.name || f.name;
// Context name alone when unique, then with namespace, then with the service, so two installations never look alike.
type CachedPlace = { key: string; state: string; observedAt: number | null; entries: unknown[]; connection: number | null };
/** Cached Activity or Sessions rows as the latest places read allows them, even from a Send poll that doesn't rescan.
 * A refusal, a revocation or a new connection drops a place's rows; callers also store that result (`settle`), so a
 * later inventory read can't bring the rows back before the section's own read succeeds. A cluster that is
 * unreachable on the same connection keeps its rows, shown as `disconnected` until it is reachable again, and keeps
 * any refusal or failure already recorded. `cleared` resets other per-read fields. */
export function withAccess<T extends CachedPlace>(cached: T[], places: Place[], cleared: Partial<T> = {}): T[] {
  return cached.map(p => {
    const q = places.find(place => place.key === p.key);
    if (!q) return p;
    const dropped = drop(p, q, cleared);
    if (dropped) return dropped;
    return q.access === 'disconnected' && (p.state === 'complete' || p.state === 'partial') ? { ...p, state: 'disconnected' } : p;
  });
}
/** Stores what `withAccess` drops; returns the same array when nothing was dropped. */
export function settle<T extends CachedPlace>(cached: T[], places: Place[], cleared: Partial<T> = {}): T[] {
  const next = cached.map(p => { const q = places.find(place => place.key === p.key); return q && drop(p, q, cleared) || p; });
  return next.every((p, i) => p === cached[i]) ? cached : next;
}
function drop<T extends CachedPlace>(p: T, q: Place, cleared: Partial<T>): T | undefined {
  const lost = q.access === 'denied' || q.access === 'revoked' ? q.access : undefined;
  const moved = q.connection !== undefined && q.connection !== p.connection;
  if (!lost && !moved) return undefined;
  const state = lost ?? 'disconnected';
  const connection = q.connection ?? p.connection;
  // Already dropped: keep the same object so storing it changes nothing.
  if (p.state === state && !p.entries.length && p.observedAt === null && p.connection === connection) return undefined;
  return { ...p, ...cleared, state, entries: [], observedAt: null, connection };
}
export function placeLabels(places: Place[]) {
  const labels = new Map<string, string>();
  const clash = (key: (p: Place) => string, p: Place) => places.filter(q => key(q) === key(p)).length > 1;
  places.forEach(p => labels.set(p.key, !clash(q => q.context, p) ? p.context : !clash(q => `${q.context}/${q.namespace}`, p) ? `${p.context} · ${p.namespace}` : `${p.context} · ${p.namespace} · ${p.service}`));
  return labels;
}
function ownedFile(source: { agent: string; tests: string }, files: SavedFile[]) {
  const matches = files.filter(f => f.state === 'readable' && f.source && sourceKey(f.source) === sourceKey(source));
  return matches.length === 1 ? matches[0] : undefined;
}
function localState(live: LiveAgents | undefined, pending: boolean) {
  if (pending) return 'updating';
  if (!live) return 'reading';
  if (live.state === 'busy') return 'busy';
  if (live.state === 'unavailable') return live.reason ?? 'read';
  return 'ok';
}
// Last result for a file: the native record, or the exact live observation when it is newer. A run in progress keeps
// the previous final result for the session; with none the result is unknown (Running is never shown for a file).
function resultFor(file: SavedFile, observed: CompleteAgents | undefined, finals: Map<string, Observation>, active: boolean) {
  let result = file.localResult ?? undefined;
  const live = observed?.observation;
  if (live?.documentId === file.documentId && (!result || live.observedAt >= result.observedAt)) result = live;
  // Native history reads normalize an in-progress persisted row to Unknown, even while the test is active.
  if (result?.state === 'running' || active && result?.state === 'unknown') return { result: finals.get(file.documentId), running: true };
  return { result, running: false };
}
type Verdict = { status: Status; pill: string; earlier?: boolean };
function localStatus(file: SavedFile, result: Observation | undefined, running: boolean, historyOk: boolean): Verdict {
  if (file.draft) return { status: 'not-started', pill: 'Draft' };
  if (!result) return running || !historyOk ? { status: 'stale', pill: 'Result unknown' } : { status: 'not-started', pill: 'Not tested' };
  const current = !!file.source && sameSource(file.source, result.source) === true;
  const verdict = result.state === 'complete' ? result.report?.verdict : undefined;
  // A failure on earlier files is still a failure; a pass on earlier files says nothing about the saved one.
  if (verdict === 'failed') return { status: 'failed', pill: 'Failed', earlier: !current };
  if (!file.source) return { status: 'stale', pill: 'Result unknown' };
  if (!current) return { status: 'stale', pill: 'Not run since your edit', earlier: true };
  if (verdict === 'passed') return { status: 'passed', pill: 'Passed' };
  if (verdict === 'cancelled') return { status: 'not-started', pill: 'Not tested' };
  return { status: 'stale', pill: 'Result unknown' };
}
// Keep the same action order as the frame, even when the next step changes.
function localActions(file: SavedFile, status: Status, chat: boolean, run: boolean): CardAction[] {
  if (file.state !== 'readable') return [];
  if (file.draft) return [{ id: 'open' }];
  return [
    { id: 'open' },
    ...(chat && status !== 'failed' ? [{ id: 'chat' as const }] : []),
    ...(run ? [{ id: 'run' as const }] : []),
  ];
}

export function buildCards(i: Inputs) {
  const files = i.files?.state === 'complete' ? i.files : undefined;
  const saved = files?.files ?? [];
  const ownershipKnown = !!files && files.historyState === 'complete';
  const history = ownershipKnown && !i.filesStale;
  const state = i.workspaceNote ? 'workspace' : localState(i.live, i.pending);
  const acts = state === 'ok' || state === 'image';
  const labels = placeLabels(i.places?.places ?? []);
  // New Sends identify the document even after an edit or when another file has identical bytes.
  // Only legacy records without document evidence may use the exactly-one-hash fallback.
  const remote = (i.places?.places ?? []).flatMap(place => place.agents.map(agent => {
    const record = i.places?.historyState === 'complete' ? agent.record : null;
    const file = record ? record.documentId ? saved.find(f => f.documentId === record.documentId)
      : record.detailState === undefined || record.detailState === 'legacy' ? ownedFile(record.source, saved) : undefined : undefined;
    return { place, agent, record, file };
  }));

  const local: Card[] = saved.map(file => {
    const { result, running } = resultFor(file, i.observed, i.finals, i.pending && i.activeDocumentId === file.documentId);
    const s = localStatus(file, result, running, history);
    const counts = result?.report && (s.status === 'passed' || s.status === 'failed' || s.earlier && result.report.verdict === 'passed') ? `${result.report.passed} of ${result.report.total} passed${s.earlier ? ', before your edit' : ''}` : undefined;
    const details: Detail[] = [];
    if (file.source) details.push({ label: 'Agent file hash', value: file.source.agent, copy: true }, { label: 'Test file hash', value: file.source.tests, copy: true });
    if (result) details.push({ label: 'Tested', value: absolute(result.observedAt) }, { label: 'Test run Agent', value: result.agentName }, { label: 'Test run Agent ID', value: result.agentUid, copy: true });
    return {
      key: `local/${file.documentId}`, groupKey: 'local', agentKey: file.documentId, title: fileTitle(file), place: 'This computer', subject: file.name,
      status: s.status, pill: s.pill, testedAt: result?.observedAt, description: file.summary?.description || file.reason || 'No description in the agent file.',
      meta: { tests: counts },
      documentId: file.state === 'readable' ? file.documentId : undefined, remote: false, actions: localActions(file, s.status, i.chat && acts, i.run && acts), details,
    };
  });
  // A stale files read keeps its matching cached inventory; Overview never pairs it with newly observed Agents.
  // Names never decide: a Bridge test run is an exact
  // installation + namespace + UID in the recorded list (or the live observation).
  const owned = new Set([...(files?.runAgents ?? []).map(a => exact(a.installation, a.namespace, a.agentUid)),
    ...(i.observed?.observation ? [exact(i.observed.installation, i.observed.observation.namespace, i.observed.observation.agentUid)] : [])]);
  // Try a task's and the Navigator's generated Agents are implementation details, not the creator's files. This is
  // display-only; it must never be used to claim ownership or authorize resource cleanup.
  const strays: Card[] = !ownershipKnown || !i.observed ? [] : i.observed.agents.filter(a => !/^bridge-(?:chat|nav)-agent-[0-9a-f]{32}$/.test(a.name) && !owned.has(exact(i.observed!.installation, a.namespace, a.uid))).map(a => ({
    key: `local/${exact(a.namespace, a.uid)}`, groupKey: 'local', agentKey: `agent/local/${a.namespace}/${a.uid}`, title: a.name, place: 'This computer', subject: a.name,
    description: 'Running on this computer, not saved here', meta: {}, remote: false, actions: [],
    details: [{ label: 'Name on the cluster', value: a.name }, { label: 'Namespace', value: a.namespace }, { label: 'Agent ID', value: a.uid, copy: true }, { label: 'Last seen', value: absolute(i.observed!.observedAt) }],
  }));
  const unavailable = i.places?.historyState === 'unavailable';
  const remoteCards: Card[] = remote.map(({ place, agent, record, file }) => {
    const earlier = !!record && !!file?.source && sameSource(record.source, file.source) === false;
    const s: { status?: Status; pill?: string } = unavailable ? { status: 'needs-you', pill: "Couldn't check" } : !record ? {}
      : place.stale || record.verdict === 'unknown' ? { status: 'stale', pill: 'Result unknown' }
        : record.verdict === 'running' ? { status: 'running', pill: 'Running' } : record.verdict === 'cancelled' ? { status: 'not-started', pill: 'Not tested' } : { status: record.verdict === 'passed' && earlier ? 'stale' : record.verdict, pill: record.verdict === 'passed' ? earlier ? 'Not run since your edit' : 'Passed' : 'Failed' };
    const name = labels.get(place.key)!;
    const details: Detail[] = [{ label: 'Name on the cluster', value: agent.name }, { label: 'Namespace', value: place.namespace }, { label: 'Agent ID', value: agent.uid, copy: true }, { label: 'Cluster', value: `${place.context} · ${place.service}` }];
    if (record) details.push({ label: 'Agent file hash', value: record.source.agent, copy: true }, { label: 'Test file hash', value: record.source.tests, copy: true });
    if (place.observedAt !== null) details.push({ label: 'Last seen', value: absolute(place.observedAt) });
    return {
      key: `${place.key}/${agent.uid}`, groupKey: place.key, agentKey: file?.documentId ?? `agent/${place.key}/${agent.uid}`, title: file ? fileTitle(file) : agent.name, place: name, subject: file?.name ?? agent.name,
      ...s, testedAt: record ? record.time * 1000 : undefined, description: file ? file.summary?.description || 'No description in the agent file.' : `Running on ${name}, not saved here`,
      meta: { tests: record && place.stale ? `Last Send ${record.verdict}` : record?.report ? `${record.report.passed} of ${record.report.total} passed${earlier ? ', before your edit' : ''}` : undefined, agent: agent.name },
      documentId: file?.state === 'readable' ? file.documentId : undefined, remote: true,
      actions: file?.state === 'readable' ? [{ id: 'open' },
        ...(!place.stale && !i.filesStale && !file.draft && i.run ? [{ id: 'run' as const }] : [])] : [], details,
    };
  });
  return { cards: [...local, ...strays, ...remoteCards], local, strays, remoteCards, saved, history, state, labels };
}

export function clusterGroups(i: Inputs, built: Built): Group[] {
  const { state, history, strays, local, labels } = built;
  const notes: Note[] = [];
  const seen = i.observed?.observedAt;
  if (i.files?.state === 'unavailable') notes.push({ text: "Couldn't read your saved files.", check: true });
  else if (i.filesStale) notes.push({ text: "Couldn't read your saved files just now. Showing what Bridge last read.", check: true });
  if (!i.files) notes.push({ text: 'Reading saved files…' });
  if (i.workspaceNote) notes.push({ text: i.workspaceNote, clusters: true });
  if (state === 'reading') notes.push({ text: 'Reading agents…' });
  if (state === 'updating') notes.push({ text: 'Updating when the test finishes.', seen });
  if (state === 'busy') notes.push({ text: 'The workspace is busy right now.', seen, check: true });
  if (i.localUnavailable) notes.push({ text: unavailableCopy.detail, clusters: true });
  else if (state === 'stopped') notes.push({ text: 'The workspace is stopped. Start it to run tests or try a task.', clusters: true });
  if (state === 'read') notes.push({ text: "Couldn't check just now.", seen, check: true });
  if (i.files?.state === 'complete' && !history && !i.filesStale) notes.push({ text: "Test history is unavailable, so other agents on this cluster aren't shown and results are unknown.", check: true });
  if (history && state === 'ok' && !local.length && !strays.length) notes.push({ text: 'No agents on this computer yet.', empty: true });
  const groups: Group[] = [{ key: 'local', title: 'This computer', notes, cards: [...local, ...strays], count: local.length + strays.length || undefined }];
  (i.places?.places ?? []).forEach(place => {
    const cards = built.remoteCards.filter(c => c.groupKey === place.key);
    const n: Note[] = [];
    if (place.observedAt === null) n.push({ text: 'Not connected since Bridge started. Connect it to see its agents.', clusters: true });
    else if (place.stale) n.push({ text: "Couldn't check just now.", seen: place.observedAt, check: true, clusters: true });
    else if (!cards.length) n.push({ text: `No agents in ${place.namespace} yet.` });
    groups.push({ key: place.key, title: labels.get(place.key)!, sub: place.namespace, notes: n, cards, count: place.observedAt === null ? undefined : cards.length });
  });
  return groups;
}
export type AgentRow = { key: string; title: string; description: string; cards: Card[]; status?: Status; testedAt?: number };
const urgency = (status?: Status) => status === 'failed' ? 0 : status === 'running' ? 1 : status === 'stale' ? 2 : 3;
export function agentRows(cards: Card[], place = 'all', name = ''): AgentRow[] {
  const rows = new Map<string, Card[]>();
  cards.forEach(card => rows.set(card.agentKey, [...(rows.get(card.agentKey) ?? []), card]));
  return [...rows].flatMap(([key, all]) => {
    const first = all.find(c => !c.remote) ?? all[0];
    const visible = all.filter(c => place === 'all' || c.groupKey === place);
    if (!visible.length || !first.title.toLocaleLowerCase().includes(name.trim().toLocaleLowerCase())) return [];
    const worst = visible.reduce((a, b) => urgency(a.status) <= urgency(b.status) ? a : b);
    const times = visible.flatMap(c => c.testedAt === undefined ? [] : [c.testedAt]);
    return [{ key, title: first.title, description: first.description, cards: visible, status: worst.status, testedAt: times.length ? Math.max(...times) : undefined }];
  }).sort((a, b) => urgency(a.status) - urgency(b.status) || (b.testedAt ?? -Infinity) - (a.testedAt ?? -Infinity) || a.title.localeCompare(b.title) || a.key.localeCompare(b.key));
}

export function summaryLabel(cards: { status?: Status }[], partial: boolean) {
  const failed = cards.filter(c => c.status === 'failed').length;
  return `${cards.length} ${cards.length === 1 ? 'agent' : 'agents'}${partial ? ' shown' : ''}${failed ? `, ${failed} failed` : ''}`;
}
// The page and the sidebar count the same rows; a filter says how many of them it leaves.
export function filteredLabel(shown: { status?: Status }[], all: { status?: Status }[], partial: boolean) {
  if (shown.length === all.length) return summaryLabel(all, partial);
  const failed = shown.filter(c => c.status === 'failed').length;
  return `${shown.length} of ${all.length} ${all.length === 1 ? 'agent' : 'agents'}${partial ? ' shown' : ''}${failed ? `, ${failed} failed` : ''}`;
}
// Empty means nothing could be hiding: no files, no remembered clusters, no Agents, every read succeeded. A stopped or
// image-limited workspace still counts as empty; a failed read, a busy list or hidden unowned Agents do not.
export function isEmpty(i: Inputs, built: Built) {
  const { state, history } = built;
  return i.files?.state === 'complete' && !i.filesStale && !!i.places && !i.placeError && !i.places.places.length && !built.cards.length
    && ['ok', 'stopped', 'image'].includes(state) && (history || !i.observed?.agents.length);
}
