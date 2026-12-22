import { useCallback, useEffect, useId, useRef, useState } from 'react';
import { Button } from '../components/Button';
import { Disclosure } from '../components/Disclosure';
import { RelativeTime } from '../components/RelativeTime';
import type { Places } from './api';
import { placeLabels, settle, withAccess } from './model';
import { LOCAL, merge, type PlaceSessions, readSessions, readTranscript, roleLabel, type Row, type Sessions, type Transcript } from './sessions-api';

/** An expanded conversation, read again whenever its place is read again. A new connection remounts it (see the row key).
 * A read that finds the place's access revoked calls `onRevoked`, so the section drops that cluster's conversations. */
function TranscriptView({ placeKey, name, createdAt, connection, revision, onRevoked }: { placeKey: string; name: string; createdAt: number; connection: number | null; revision: number | null; onRevoked: () => void }) {
  const [transcript, setTranscript] = useState<Transcript>();
  // Overview's callbacks change identity on every render; only a new read may call this one.
  const revoked = useRef(onRevoked);
  revoked.current = onRevoked;
  useEffect(() => {
    let cancelled = false;
    void readTranscript(placeKey, name, createdAt, connection).then(value => {
      if (cancelled) return;
      setTranscript(value);
      if (value.state === 'revoked') revoked.current();
    });
    return () => { cancelled = true; };
  }, [placeKey, name, createdAt, connection, revision]);
  if (!transcript) return <p className="overview-activity-meta" role="status">Reading the conversation…</p>;
  if (transcript.state === 'denied') return <p className="overview-activity-meta" role="status">This account can't read this conversation.</p>;
  if (transcript.state === 'outdated') return <p className="overview-activity-meta" role="status">Reading conversations on this computer needs a newer version of Bridge.</p>;
  if (transcript.state === 'revoked') return <p className="overview-activity-meta" role="status">Connect to this cluster again to read the conversation.</p>;
  if (transcript.state === 'replaced') return <p className="overview-activity-meta" role="status">This conversation was removed, or its name now belongs to a newer one, so its messages aren't shown.</p>;
  if (transcript.state !== 'complete' && transcript.state !== 'partial') return <p className="overview-activity-meta" role="status">Bridge couldn't read this conversation.</p>;
  // A partial read with nothing readable is not an empty conversation.
  if (!transcript.messages.length) return <p className="overview-activity-meta" role={transcript.state === 'partial' ? 'status' : undefined}>{transcript.state === 'partial' ? "Bridge couldn't read this conversation's messages." : 'No messages yet.'}</p>;
  return <>
    {transcript.state === 'partial' && <p className="overview-activity-meta">Showing the latest {transcript.messages.length} messages Bridge could read.</p>}
    <ol className="overview-transcript">{transcript.messages.map((m, i) => <li key={i} className={`overview-transcript-${m.role === 'user' ? 'user' : 'other'}`}>
      <p className="overview-activity-meta">{roleLabel(m.role)}{m.at !== null && <> · <RelativeTime value={m.at} /></>}</p>
      {m.text ? <p className="overview-transcript-text">{m.text}{m.cut && '…'}</p> : m.cut && <p className="overview-activity-meta">Content Bridge doesn't show here.</p>}
      {!!m.tools.length && <p className="overview-activity-meta">Called {m.tools.map((t, j) => <span key={j}>{j > 0 && ', '}<code>{t}</code></span>)}</p>}
    </li>)}</ol>
  </>;
}

function Entry({ row, place, onRevoked }: { row: Row; place: string; onRevoked: () => void }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  const messages = `${row.messageCount} ${row.messageCount === 1 ? 'message' : 'messages'}`;
  // Laid out like a Recent activity row: name and facts, the time, then the disclosure at the end.
  return <li className="overview-activity-entry" aria-label={`${row.name} on ${place}, ${messages}`}>
    <div className="overview-activity-row">
      <div className="overview-activity-name">
        <h3 className="overview-agent-title">{row.name}</h3>
        <p className="overview-activity-meta">on {row.placeKey === LOCAL ? place : <code>{place}</code>}{row.sessionType && <> · {row.sessionType}</>} · {messages} · started <RelativeTime value={row.createdAt} /></p>
        {/* `agent` is set only when Bridge read the Task and it had not finished. */}
        {row.activeTask && <p className="overview-activity-meta">{row.agent ? <>Running <code>{row.activeTask}</code> with <code>{row.agent}</code></> : <>Active Task <code>{row.activeTask}</code></>}</p>}
      </div>
      <span className="overview-time"><RelativeTime value={row.updatedAt} /></span>
      <Disclosure label="Conversation" open={open} onOpenChange={setOpen} controls={id}>{null}</Disclosure>
    </div>
    {open && <div id={id} className="overview-activity-details"><TranscriptView placeKey={row.placeKey} name={row.name} createdAt={row.createdAt} connection={row.connection} revision={row.readAt} onRevoked={onRevoked} /></div>}
  </li>;
}

/** `workspace` is Overview's `<local workspace state>/<busy>` key; these states lead to a new boot. */
const startingBoot = (workspace?: string) => ['starting', 'preparing', 'installing'].includes(workspace?.split('/')[0] ?? '');

/** Sessions in this computer's workspace and on connected clusters, read only. Channel (gateway) Sessions aren't listed.
 * `revision` changes once per Overview visit or check, after its first places read lands; each new revision reads
 * conversations once. `onCheck` rereads Overview's places, which starts a new revision. */
export function SessionList({ active, places, revision, workspace, onCheck }: { active: boolean; places?: Places; revision: number; workspace?: string; onCheck: () => void }) {
  const [sessions, setSessions] = useState<Sessions>();
  const [failed, setFailed] = useState(false);
  const request = useRef(0);
  // Read after each places read, one read at a time, as Recent activity does.
  const reading = useRef(false);
  const queued = useRef(false);
  const start = useCallback(function next() {
    if (reading.current) { queued.current = true; return; }
    reading.current = true;
    const current = ++request.current;
    void readSessions().then(value => {
      reading.current = false;
      // A superseded response is dropped, but a read queued behind it still runs. Unmounting clears the queue.
      if (current === request.current) {
        setFailed(!value);
        if (value) setSessions(previous => ({
          // An unreadable place keeps what Bridge last read on the same connection, and a refusal stands until a
          // Sessions read succeeds. A denied or revoked place, or a new connection, drops its conversations: access
          // was refused or replaced, not merely interrupted.
          places: value.places.map(p => {
            const prior = previous?.places.find(q => q.key === p.key);
            const keep = (p.state === 'unavailable' || p.state === 'disconnected') && p.connection !== null && prior?.connection === p.connection;
            if (keep && prior?.state === 'denied') return { ...prior, state: 'denied' as const };
            return keep && prior?.entries.length ? { ...p, entries: prior.entries, observedAt: prior.observedAt, unsupported: prior.unsupported } : p;
          }),
        }));
      }
      if (queued.current) { queued.current = false; next(); }
    });
  }, []);
  // Read once per revision: a revisit with cached places waits for the visit's own places read, and Send polling of
  // places doesn't reread. A workspace starting or stopping changes `workspace` without a new revision; it reads again too.
  const readFor = useRef<number>(undefined);
  const readWorkspace = useRef(workspace);
  useEffect(() => {
    if (workspace === readWorkspace.current) return;
    // A workspace change makes a read already under way stale: its answer is dropped and a fresh read follows it.
    request.current++;
    // A workspace starting brings a new boot, so this computer's rows from the old one go now; a stop keeps them.
    if (startingBoot(workspace)) setSessions(previous => previous && { ...previous, places: previous.places.filter(p => p.key !== LOCAL) });
  }, [workspace]);
  useEffect(() => {
    if (active && places && (revision !== readFor.current || workspace !== readWorkspace.current)) {
      readFor.current = revision; readWorkspace.current = workspace; start();
    }
    // A hidden tab drops a queued read; the next revision starts a fresh one.
    if (!active) queued.current = false;
  }, [active, places, revision, workspace, start]);
  useEffect(() => () => { request.current++; queued.current = false; readFor.current = undefined; }, []);
  // A refusal, revocation or new connection from any places read stands until this section's own read succeeds.
  useEffect(() => {
    if (places) setSessions(previous => { if (!previous) return previous; const next = settle(previous.places, places.places, { unsupported: 0 }); return next === previous.places ? previous : { ...previous, places: next }; });
  }, [places]);
  const labels = placeLabels(places?.places ?? []).set(LOCAL, 'this computer');
  const read = withAccess(sessions?.places ?? [], places?.places ?? [], { unsupported: 0 }).filter(p => labels.has(p.key));
  // A place counts once it has been connected: a failed read keeps its connection and isn't asked to connect.
  const connected = read.filter(p => p.state !== 'disconnected' || p.entries.length || p.connection !== null);
  const rows = merge(connected).slice(0, 50);
  // Only reads that listed everything can say there are none; a failed or refused read leaves its note instead.
  const settled = !failed && connected.every(p => p.state === 'complete' && p.unsupported === 0);
  const note = (p: PlaceSessions) => {
    const name = labels.get(p.key);
    if (p.state === 'outdated') return `Listing conversations on this computer needs a newer version of Bridge.`;
    if (p.state === 'denied') return p.key === LOCAL ? `Bridge isn't allowed to list conversations on this computer.` : `Can't list conversations on ${name}: this account isn't allowed to read Sessions.`;
    if (p.state === 'unavailable') return `Couldn't read conversations on ${name} just now.${p.entries.length ? ' Showing what Bridge last saw.' : ''}`;
    if (p.state === 'partial') return `${p.key === LOCAL ? 'This computer' : name} has more conversations than Bridge reads at once, so conversations started earlier aren't listed, even if they're still in use.`;
    if (p.state === 'revoked') return `Connect to ${name} again to see its conversations.`;
    if (p.state === 'disconnected' && p.entries.length) return p.key === LOCAL ? `The workspace on this computer isn't running now. Showing what Bridge last saw.` : `${name} isn't connected now. Showing what Bridge last saw.`;
  };
  const unsupported = (p: PlaceSessions) => p.unsupported > 0
    && `${p.unsupported === 1 ? '1 conversation' : `${p.unsupported} conversations`} on ${labels.get(p.key)} ${p.unsupported === 1 ? 'has an ID' : 'have IDs'} Bridge can't open yet, so ${p.unsupported === 1 ? "it isn't" : "they aren't"} listed.`;
  const notes = read.flatMap(p => [[p.key, note(p)] as const, [`${p.key}/unsupported`, unsupported(p) || undefined] as const]).filter((n): n is readonly [string, string] => !!n[1]);
  // A connected place whose last read failed reports `disconnected` with its connection kept, and can be read again.
  const retry = failed || read.some(p => p.state === 'unavailable' || p.state === 'denied' || (p.state === 'disconnected' && p.connection !== null));
  return <section className="overview-activity" aria-label="Conversations">
    <header className="overview-activity-head">
      <h2>Conversations</h2>
      <span className="overview-activity-sub">on this computer and connected clusters, most recent first</span>
    </header>
    <p className="overview-note">Conversations started through Telegram, Teams or other channels aren't listed here yet.</p>
    {failed && <p className="overview-note" role="status">Couldn't read conversations just now.{sessions && ' Showing what Bridge last saw.'}</p>}
    {notes.map(([key, text]) => <p key={key} className="overview-note" role="status">{text}</p>)}
    {retry && <div className="overview-note"><Button kind="quiet" onClick={onCheck}>Check conversations again</Button></div>}
    {!sessions ? places && !failed && <p className="overview-note" role="status">Reading conversations…</p>
      : !connected.length ? <p className="overview-note">Conversations appear here once the workspace is ready on this computer or a cluster is connected.</p>
      : !rows.length ? settled && <p className="overview-note">No conversations yet.</p>
      : <ol className="overview-activity-list">{rows.map(row => <Entry key={`${row.placeKey}/${row.connection ?? ''}/${row.name}/${row.createdAt}`} row={row} place={labels.get(row.placeKey)!} onRevoked={onCheck} />)}</ol>}
  </section>;
}
