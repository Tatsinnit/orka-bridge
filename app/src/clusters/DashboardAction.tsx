import { useEffect, useRef, useState } from 'react';
import { Button } from '../components/Button';
import { openDashboard, type DashboardOutcome } from './api';

// What each answer means for the person, in the order they would act on it.
export const dashboardWords: Record<DashboardOutcome, string> = {
  opened: 'The Orka dashboard opened in its own window, signed in. Downloads and links to other sites don’t open there.',
  dashboardOff: 'This Orka installation doesn’t serve the dashboard. Its administrator can turn it on with the Helm value controller.dashboard.enabled=true.',
  needsServiceAccount: 'Bridge signs in to the dashboard only with a ServiceAccount. Use this cluster with a ServiceAccount to open it here.',
  notConnected: 'Reconnect this cluster to open its dashboard.',
  failed: 'Couldn’t open the dashboard. Check access again, then try once more.',
};

// One window per place: pressing again focuses it. `placeKey` is the place in use.
export function useDashboard(placeKey: string | undefined) {
  const [busy, setBusy] = useState(false);
  const [outcome, setOutcome] = useState<DashboardOutcome>();
  const current = useRef(placeKey);
  useEffect(() => { current.current = placeKey; setOutcome(undefined); }, [placeKey]);
  async function open() {
    if (!placeKey || busy) return;
    const asked = placeKey;
    setBusy(true); setOutcome(undefined);
    try {
      const answer = await openDashboard(asked);
      if (current.current === asked) setOutcome(answer);
    } finally { setBusy(false); }
  }
  return { busy, outcome, open };
}

export function DashboardButton({ dashboard, disabled }: { dashboard: ReturnType<typeof useDashboard>; disabled?: boolean }) {
  return <Button type="button" kind="secondary" size="large" disabled={disabled || dashboard.busy}
    title={disabled ? 'Checking this cluster first' : undefined} onClick={() => { void dashboard.open(); }}>
    {dashboard.busy ? 'Opening dashboard…' : 'Open dashboard'}
  </Button>;
}

export function DashboardNotice({ outcome }: { outcome?: DashboardOutcome }) {
  if (!outcome) return null;
  return <p role={outcome === 'opened' ? 'status' : 'alert'}>{dashboardWords[outcome]}</p>;
}
