import { firstTestPreference } from '../setup/first-test';
import { welcomePreference } from '../setup/Welcome';

// The guided first run adds a steps header until a new person leaves setup. On a first launch it
// starts here; later launches with nothing set up resume it alongside Welcome (resumeGuidedFirstRun).
export const guidedPreference = 'bridge.firstRun.v1';
export function guidedFirstRun() {
  try {
    const value = localStorage.getItem(guidedPreference);
    if (value === 'active') return true;
    // Welcome or the automatic first test having run means this isn't a first launch, even if this key is new.
    if (value !== null || localStorage.getItem(welcomePreference) === '1' || localStorage.getItem(firstTestPreference) !== null) return false;
    localStorage.setItem(guidedPreference, 'active');
    return true;
  } catch { return false; }
}
export function resumeGuidedFirstRun() {
  try { localStorage.setItem(guidedPreference, 'active'); } catch { /* A presentation preference must not block Bridge. */ }
}
export function finishGuidedFirstRun() {
  try { localStorage.setItem(guidedPreference, 'done'); } catch { /* A presentation preference must not block Bridge. */ }
}

export const guidedSteps = ['Set up', 'Connect AI', 'Try it'] as const;
// With a saved first job the last step is that job, not the example's first test.
export const guidedJobSteps = ['Set up', 'Connect AI', 'Run your job'] as const;
// Setup's four stages map onto three guided steps: choosing and starting the workspace are one. A saved first job
// already counts three: setting up, connecting the AI and running the job.
export function guidedStep(setupStep: number, done: boolean, job = false): number {
  if (done) return guidedSteps.length;
  if (job) return Math.min(2, Math.max(0, setupStep - 1));
  return setupStep >= 4 ? 2 : setupStep === 3 ? 1 : 0;
}
