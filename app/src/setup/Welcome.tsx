import { type FormEvent, useEffect, useRef, useState } from 'react';
import { Button } from '../components/Button';
import { unavailableCopy } from './availability';
import { prepareFirstJobPrompt } from './first-job';
import { setupTime, type WorkspaceRequirements } from './requirements';

export const welcomePreference = 'bridge.welcomeSeen.v1';
export function hasSeenWelcome() {
  try { return localStorage.getItem(welcomePreference) === '1'; }
  catch { return false; }
}

// Each starter fills the box with a whole job, one the AI can finish quickly without asking for more. The person can
// still edit it. A job's agent can use only web_fetch, so the pages are small, stable plain-text files on long-lived
// hosts (dl.k8s.io also serves the example agent's test); the last needs no page at all.
const starters = [
  { label: 'Summarize a web page', prompt: 'Read RFC 2119 at https://www.rfc-editor.org/rfc/rfc2119.txt and explain in three short bullet points when a specification says MUST, SHOULD and MAY.' },
  { label: 'Look up a live fact', prompt: 'What is the current stable version of Kubernetes? Read https://dl.k8s.io/release/stable.txt and answer in one sentence, with the version exactly as the page gives it.' },
  { label: 'Turn notes into a to-do list', prompt: 'Turn these notes into a to-do list with an owner and a due day for each item: Priya sends the launch email on Tuesday. Sam fixes the sign-up bug before Monday. Lee books the venue by Friday and shares the budget with Priya.' },
];

// The first screen asks for the job; saving it starts setup on this computer. Start with an example needs no typing:
// it is the guided setup that ends on the example agent's first test. Someone who already runs Orka goes to their cluster.
export default function Welcome({ titleId, onStart, onExample, onCluster, unavailable, requirements, downloaded = false }: {
  titleId?: string; onStart: (prompt: string) => Promise<string | undefined>; onExample: () => void; onCluster: () => void;
  unavailable?: boolean; requirements?: WorkspaceRequirements | null; downloaded?: boolean;
}) {
  const [prompt, setPrompt] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const field = useRef<HTMLTextAreaElement>(null);
  useEffect(() => { if (error && !busy) field.current?.focus(); }, [busy, error]);
  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy || unavailable) return;
    const prepared = prepareFirstJobPrompt(prompt);
    if (!prepared.ok) { setError(prepared.message); return; }
    setBusy(true); setError(undefined);
    const failure = await onStart(prepared.prompt);
    setBusy(false); setError(failure);
  }
  return <section className="welcome-screen">
    <div className="art-orca" aria-hidden="true" />
    <h1 id={titleId}>What do you want done?</h1>
    <form className="job-intake" onSubmit={event => { void submit(event); }}>
      <label className="sr-only" htmlFor="first-job-prompt">What do you want done?</label>
      <textarea ref={field} id="first-job-prompt" rows={3} maxLength={8192} value={prompt} disabled={busy || unavailable}
        aria-invalid={!!error} aria-describedby="first-job-line" onChange={event => { setPrompt(event.currentTarget.value); setError(undefined); }} />
      {/* An error takes the line's place along the foot, so the box keeps its size. */}
      <div className="job-intake-actions">
        {error ? <p className="job-intake-line" id="first-job-line" role="alert">{error}</p>
          : <span className="job-intake-line" id="first-job-line">{unavailable ? unavailableCopy.job : 'Runs in a private workspace on this computer. Connecting AI also sends this job to your selected provider.'}</span>}
        <Button kind="primary" size="large" type="submit" aria-label={busy ? 'Saving job' : 'Save job and set up'} disabled={busy || unavailable || !prompt.trim()}>{busy ? 'Saving job…' : 'Save job and set up'}</Button>
      </div>
    </form>
    <div className="job-starters" role="group" aria-label="Or try"><span className="muted">Or try</span>{starters.map(starter => <Button key={starter.label} type="button" kind="secondary" size="small" disabled={busy || unavailable} onClick={() => { setPrompt(starter.prompt); setError(undefined); field.current?.focus(); }}>{starter.label}</Button>)}</div>
    <ol className="welcome-journey" aria-label="What happens next">
      <li><span className="journey-number" aria-hidden="true">1</span><b>Set up</b><span>Download and start a private workspace.</span></li>
      <li><span className="journey-number" aria-hidden="true">2</span><b>Connect AI</b><span>Choose GitHub Copilot or your own key.</span></li>
      <li><span className="journey-number" aria-hidden="true">3</span><b>Run your job</b><span>Your connected AI starts it and reviews the result.</span></li>
    </ol>
    <div className="welcome-actions">
      {/* A build without the local cluster has no example to run here: the cluster is the way on. */}
      {unavailable ? <Button kind="secondary" size="large" type="button" className="welcome-expert" disabled={busy} onClick={onCluster}>I already run Orka on a cluster</Button>
        : <Button kind="secondary" size="large" type="button" disabled={busy} onClick={onExample}>Start with an example</Button>}
      {/* Nothing is downloaded on a build without the local cluster, so there is no download to time. */}
      {unavailable ? <p className="muted">{unavailableCopy.welcome}</p> : <span className="muted">{setupTime(requirements, downloaded)}</span>}
      {!unavailable && <Button kind="quiet" type="button" className="welcome-expert" disabled={busy} onClick={onCluster}>I already run Orka on a cluster</Button>}
    </div>
    <p className="welcome-privacy">NOTHING LEAVES THIS COMPUTER DURING SETUP. NO ACCOUNT IS CREATED.</p>
  </section>;
}
