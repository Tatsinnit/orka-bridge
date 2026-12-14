import { invoke, isTauri } from '@tauri-apps/api/core';
import { useEffect, useRef, useState } from 'react';
import type { SelectedPlace } from '../clusters/api';
import type { ChatSnapshot } from '../designer/chat-api';
import { Button } from './Button';
import { Disclosure } from './Disclosure';
import './conversation-history.css';

type Scope = { kind: 'thisComputer' } | { kind: 'connectedCluster'; targetId: string } | { kind: 'rememberedCluster'; key: string };
type Place = { scope: Scope; name: string };
export function historyPlace(place: SelectedPlace): Place | undefined {
  if (place.kind === 'thisComputer') return { scope: place, name: 'This computer' };
  if (place.target) return { scope: { kind: 'connectedCluster', targetId: place.target.id }, name: place.target.context_name };
  if (place.pending?.key) return { scope: { kind: 'rememberedCluster', key: place.pending.key }, name: place.pending.name };
}

type SavedTurn = { message: string; answer: string | null; finishedAt: number };
function isSavedTurn(value: unknown): value is SavedTurn {
  if (!value || typeof value !== 'object') return false;
  const { message, answer, finishedAt } = value as Partial<SavedTurn>;
  return typeof message === 'string' && (answer === null || typeof answer === 'string')
    && typeof finishedAt === 'number' && Number.isSafeInteger(finishedAt) && finishedAt >= 0 && finishedAt <= 8.64e15;
}
function isArchive(value: unknown): value is SavedTurn[][] {
  return Array.isArray(value) && value.every(group => Array.isArray(group) && group.length > 0 && group.every(isSavedTurn));
}
const date = (time: number) => new Date(time).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });

// A fast send can settle between reads without any observed busy transition.
export function historyRevision(snapshot?: ChatSnapshot) {
  const turns = snapshot?.versions.at(-1)?.turns;
  return snapshot && `${snapshot.state}:${snapshot.versions.length}:${turns?.length}:${turns?.at(-1)?.finishedAt}`;
}

export const historySaveWarning = 'Bridge couldn’t confirm that a settled turn was saved to history.';
type Props = { place?: Place; documentId?: string; busy?: boolean; revision?: string; saveFailed?: boolean };
export function ConversationHistory({ place, ...props }: Props) {
  // Remount on scope change so a slow read or clear can never display the previous place or document.
  return place && isTauri() ? <Archive key={JSON.stringify([place.scope, props.documentId])} place={place} {...props} /> : null;
}
function Archive({ place, documentId, busy, revision, saveFailed }: Omit<Props, 'place'> & { place: Place }) {
  const [open, setOpen] = useState(false);
  const [groups, setGroups] = useState<SavedTurn[][]>();
  const [readFailed, setReadFailed] = useState(false);
  const [clearState, setClearState] = useState<'idle' | 'confirm' | 'clearing' | 'failed'>('idle');
  const summary = useRef<HTMLElement>(null);
  const [scope] = useState(() => place.scope);
  const clearing = clearState === 'clearing';
  useEffect(() => {
    if (!open || clearing) return;
    let current = true;
    void invoke<unknown>('conversation_history_read', { documentId, place: scope }).then(value => {
      if (!current) return;
      if (isArchive(value)) { setGroups(value); setReadFailed(false); }
      else setReadFailed(true);
    }, () => { if (current) setReadFailed(true); });
    return () => { current = false; };
  }, [open, clearing, busy, revision, documentId, scope]);
  async function clear() {
    setClearState('clearing');
    try {
      await invoke('conversation_history_clear', { documentId, place: scope });
      setGroups([]); setClearState('idle'); summary.current?.focus();
    } catch { setClearState('failed'); }
  }
  const label = documentId ? 'Try a task history' : 'Chat history';
  return <div className="conversation-history">
    {saveFailed && <p role="alert">{historySaveWarning}</p>}
    <Disclosure label={label} hint="Read-only" open={open} summaryRef={summary} onOpenChange={next => { setOpen(next); if (!next && !clearing) setClearState('idle'); }}>
      {open && <div className="conversation-history-body">
        <p className="muted">Saved on this computer for {place.name}. This history is read-only and doesn’t continue a live conversation. Bridge keeps recent turns, including any sensitive text in them.</p>
        {readFailed ? <p role="status">Bridge couldn’t read this history. Close and reopen it to try again.</p> : groups === undefined ? <p role="status">Reading history…</p> : groups.length === 0 ? <p>No saved turns for this place.</p> : groups.map((turns, index) => <Disclosure key={`${turns[0].finishedAt}-${index}`} label={`${documentId ? 'Task' : 'Conversation'} · ${date(turns[0].finishedAt)}`}>
          <ol className="conversation-history-turns">{turns.map((turn, i) => <li key={i}>
            <time className="muted" dateTime={new Date(turn.finishedAt).toISOString()}>{date(turn.finishedAt)}</time>
            <p className="section-label">You</p><p className="conversation-history-text">{turn.message}</p>
            <p className="section-label">{documentId ? 'Agent' : 'Navigator'}</p><p className="conversation-history-text">{turn.answer?.trim() ? turn.answer : 'No answer was recorded.'}</p>
          </li>)}</ol>
        </Disclosure>)}
        {clearState === 'failed' && <p role="alert">Bridge couldn’t confirm that history was cleared.</p>}
        {(clearState === 'confirm' || clearing) ? <div className="conversation-history-actions">
          <p>Clear saved turns for {place.name}? This doesn’t change the live conversation or anything on the cluster. Later turns can still be saved.</p>
          <Button type="button" kind="secondary" disabled={clearing} onClick={() => setClearState('idle')}>Keep history</Button>{' '}
          <Button type="button" className="button-danger" kind="secondary" disabled={clearing} onClick={() => { void clear(); }}>{clearing ? 'Clearing…' : 'Clear saved turns'}</Button>
        </div> : !!groups?.length && <Button type="button" kind="quiet" onClick={() => setClearState('confirm')}>Clear history</Button>}
      </div>}
    </Disclosure>
  </div>;
}
