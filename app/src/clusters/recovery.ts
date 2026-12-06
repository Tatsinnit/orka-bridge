import type { ClusterFailure } from './api';

const checks: Record<ClusterFailure['check'], string> = {
  configuration: 'Your kubeconfig could not be read.', credentials: "Couldn't sign in to this cluster.", clusterApi: "Couldn't reach this cluster.",
  compatibility: "Couldn't confirm this Orka installation is supported.", serviceAccount: "Couldn't use the service account.",
  permissions: "Couldn't confirm your access to this cluster.", orkaIdentity: "Couldn't verify your account and namespace.", orkaConnection: "Couldn't connect to Orka.",
  orkaPodSelection: "Couldn't select an Orka Pod.", orkaPeerValidation: "Couldn't verify the Orka Pod.",
  orkaPortForward: "Couldn't open the Kubernetes port-forward to Orka.",
  agents: "Couldn't read agents from this cluster.", providers: "Couldn't read AI connections from this cluster.", tools: "Couldn't check the required tools on this cluster.",
};
const results: Record<ClusterFailure['result'], string> = {
  unknown: 'The reason is unknown.', connectionFailed: 'The connection could not be opened.',
  timedOut: 'The check timed out.', authenticationRejected: 'The sign-in was rejected.', permissionDenied: 'Access was denied.',
  unsupportedCredential: 'This credential method could not be used.', incompatible: 'The Orka schema or watch namespace is incompatible.',
  identityRejected: 'The cluster rejected the account or namespace.', noProviders: 'No AI connections are configured on this cluster.',
  notFound: 'A required item was not found.', notReady: 'The selected AI connection is not ready.',
};
// What each check was doing, in words for the Details on screen. Copy details for help keeps the raw names.
const steps: Record<ClusterFailure['check'], string> = {
  configuration: 'Reading your kubeconfig', credentials: 'Signing in to the cluster', clusterApi: 'Reaching the cluster',
  compatibility: 'Checking the Orka installation', serviceAccount: 'Using the ServiceAccount', permissions: 'Checking your access',
  orkaIdentity: 'Checking your account and namespace', orkaConnection: 'Connecting to Orka', agents: 'Reading agents',
  orkaPodSelection: 'Selecting an Orka Pod', orkaPeerValidation: 'Verifying the Orka Pod',
  orkaPortForward: 'Opening the Kubernetes port-forward to Orka', providers: 'Reading AI connections', tools: 'Checking the required tools',
};
const destinationUnverified = 'The Orka destination could not be verified.';
function isDestinationRejection({ check, result }: ClusterFailure) {
  return result === 'identityRejected' && ['orkaConnection', 'orkaPodSelection', 'orkaPeerValidation'].includes(check);
}
export function clusterFailureWords(failure: ClusterFailure) {
  return { step: steps[failure.check], result: isDestinationRejection(failure) ? destinationUnverified : results[failure.result] };
}
export function clusterRecovery(failure: ClusterFailure) {
  const { check, result } = failure;
  if (isDestinationRejection(failure)) {
    return {
      cause: `${destinationUnverified} Bridge did not send the Orka credential.`,
      next: 'Choose your cluster again in Clusters. Ask its administrator to check the Service, Pod and controller ownership before retrying.',
    };
  }
  const next = check === 'configuration' ? 'Correct your kubeconfig, then press Reload kubeconfig.'
    : check === 'credentials' || result === 'unsupportedCredential' ? 'Check its sign-in method and credential plugin outside Bridge. If you change kubeconfig, press Reload kubeconfig, select the context and use the cluster again. Otherwise, check again.'
    : result === 'connectionFailed' && check === 'orkaPodSelection' ? 'Ask your cluster administrator to check that the Orka controller is ready and that you can list its Pods.'
    : result === 'connectionFailed' && check === 'orkaPeerValidation' ? 'Ask your cluster administrator to check that the Orka Service, Pod and controller can be read.'
    : result === 'connectionFailed' && check === 'orkaPortForward' ? 'Check again. If it still fails, ask your cluster administrator to check Pod port-forwarding.'
    : result === 'connectionFailed' ? 'Check connectivity and any VPN you use, then check again.'
    : result === 'authenticationRejected' ? 'Refresh the sign-in outside Bridge, then press Reload kubeconfig, select the context and use the cluster again.'
    : result === 'permissionDenied' ? 'Ask your cluster administrator to check access for this check, then check again.'
    : check === 'compatibility' ? 'Ask your cluster administrator to check the Orka schema and watched namespace, then check again.'
    : check === 'serviceAccount' ? 'Check the existing ServiceAccount name and token-request access with your cluster administrator, then check again.'
    : check === 'orkaIdentity' ? 'Ask your cluster administrator to check this Orka identity and watched namespace, then check again.'
    : check === 'providers' && result === 'noProviders' ? 'Ask your cluster administrator to configure an AI connection, then check again.'
    : 'Check again. If it still fails, copy the details for help.';
  return { cause: check === 'configuration' ? checks.configuration : `${checks[check]} ${results[result]}`, next };
}
export function clusterDetails(failure: ClusterFailure, operation: string) {
  return ['Bridge cluster connection', `Operation: ${operation}`, `Check: ${failure.check}`, `Result: ${failure.result}`].join('\n');
}
