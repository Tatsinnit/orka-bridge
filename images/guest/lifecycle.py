"""Create or resume this guest's offline infrastructure through kmx only."""
import argparse
import fcntl
import json
import os
import re
import stat
import subprocess
import sys
import tempfile
import time
import uuid
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
from contextlib import contextmanager
from datetime import datetime, timezone
from pathlib import Path
from typing import TYPE_CHECKING

if __package__ or TYPE_CHECKING:
    from .cache import encoded
    from .lock import (
        checked_file,
        guest_engine,
        guest_tool_names,
        input_identity,
        load_lock,
        matches,
        model_images,
        read_json,
        require,
        validate_lock,
        validate_source_offline,
    )
else:
    from cache import encoded
    from lock import (
        checked_file,
        guest_engine,
        guest_tool_names,
        input_identity,
        load_lock,
        matches,
        model_images,
        read_json,
        require,
        validate_lock,
        validate_source_offline,
    )

BUNDLE = Path('/opt/bridge/bundle')
PHASES = ('identity-prepared', 'cluster-ready', 'cache-verified', 'orka-ready', 'infrastructure-ready')
# A controller that starts before Service routing works crashes; kubelet back-off doubles from 10 s.
# Leave room for several such restarts on a slow host; the unit's start timeout still bounds the run.
SERVING_SECONDS = 600
# A reuse attempt gives up after this, plus one round of checks each bounded at 5 s (at most 13 API
# reads and one image lookup per image), and runs the full path instead. The unit's start timeout
# allows 300 s for it on top of the full path's 900 s.
REUSE_SECONDS = 180
REUSE_READ = '--request-timeout=5s'
# CoreDNS and the only Orka workloads kmx's offline profile renders.
WORKLOADS = (('kube-system', 'coredns'), ('orka-system', 'orka-api-controller'), ('orka-system', 'orka-api-workspace-publisher'), ('orka-system', 'orka-api-scm-egress-proxy'))
# The node's runtime gets this long to answer after kmx reports the cluster up, and each image
# this many imports, the next one after a pause this many seconds longer than the last.
RUNTIME_SECONDS = 60
IMPORT_ATTEMPTS = 3
IMPORT_BACKOFF_SECONDS = 3
ORKA_READYZ = '/api/v1/namespaces/orka-system/services/http:orka-api:api/proxy/readyz'


def refusal(stderr):
    """Bounded kmx context and closing lines, without terminal escapes or its confirmation box."""
    if len(stderr) > 64 * 1024:
        stderr = stderr[:48 * 1024] + b'\n... stderr omitted ...\n' + stderr[-16 * 1024:]
    text = re.sub(r'\x1b\[[0-9;?]*[A-Za-z]', '', stderr.decode(errors='replace'))
    lines = [''.join(c for c in line if c.isprintable()).strip() for line in text.splitlines()]
    lines = [line for line in lines if line and line[0] not in '\u2502\u256d\u2570\u250c\u2514\u2500']
    joined = ' | '.join(lines)
    if len(lines) <= 43 and len(joined) <= 8192:
        return joined
    # A kind/kubeadm stack can bury the cause far above kmx's closing summary.
    return ' | '.join(lines[:40])[:6144] + ' | ... | ' + ' | '.join(lines[-3:])[-2039:]


def execute(argv, *, env=None, stdin=None, timeout=600, explain=False):
    with open(stdin, 'rb') if stdin is not None else open(os.devnull, 'rb') as stream:
        result = subprocess.run(argv, env=env, stdin=stream, capture_output=True, timeout=timeout, check=False)
    if result.returncode != 0:
        name = Path(argv[0]).name
        # kmx states why it refused, and so do the node's image tools when asked to explain;
        # other children's raw output stays out of the journal.
        if name == 'kmx':
            raise ValueError('command failed: kmx' + (': ' + reason if (reason := refusal(result.stderr)) else ''))
        if explain:
            raise ValueError('command failed: ' + name + ' exited ' + str(result.returncode) + (': ' + reason if (reason := refusal(result.stderr)) else ''))
        raise ValueError('command failed: ' + name)
    require(len(result.stdout) <= 1024 * 1024, 'command output exceeds bound')
    return result.stdout.decode()


@contextmanager
def operation_lock(state):
    fd = os.open(state / 'bootstrap.lock', os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise ValueError('bootstrap busy') from error
        yield
    finally:
        os.close(fd)


def save(state, journal):
    path = state / 'bootstrap.json'
    temporary = state / 'bootstrap.json.partial'
    fd = os.open(temporary, os.O_CREAT | os.O_TRUNC | os.O_WRONLY | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, 'wb') as stream:
        stream.write(encoded(journal) + b'\n')
        stream.flush()
        os.fsync(stream.fileno())
    temporary.replace(path)
    directory = os.open(state, os.O_DIRECTORY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


def cluster_descriptor(state, installation, backend):
    require(backend in ('kind', 'k3s-host'), 'unsupported cluster backend')
    identity = uuid.UUID(installation)
    require(identity.int and str(identity) == installation, 'invalid cluster installation')
    cluster = 'bridge-' + identity.hex
    kind = backend == 'kind'
    return {'schemaVersion': 'bridge-cluster/v1', 'installationId': installation, 'backend': backend,
            'context': ('kind-' if kind else 'k3s-') + cluster, 'kubeconfig': str(state / 'kubeconfig'),
            'runtimeSocket': '/var/run/docker.sock' if kind else '/run/k3s/containerd/containerd.sock',
            'nodeName': cluster + '-control-plane' if kind else cluster}


def existing_cluster(state, expected):
    meta = state.lstat()
    require(stat.S_ISDIR(meta.st_mode) and meta.st_uid == os.geteuid() and not meta.st_mode & 0o022,
            'unsafe cluster directory')
    try:
        fd = os.open(state / 'cluster.json', os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_NOCTTY)
    except FileNotFoundError:
        return None
    with os.fdopen(fd, 'rb') as source:
        meta = os.fstat(fd)
        require(stat.S_ISREG(meta.st_mode) and meta.st_uid == os.geteuid() and meta.st_nlink == 1
                and stat.S_IMODE(meta.st_mode) == 0o600, 'unsafe cluster descriptor')
        raw = source.read(4097)
    require(len(raw) <= 4096, 'oversized cluster descriptor')
    descriptor = read_json(raw.decode('utf-8'))
    require(descriptor == expected, 'invalid cluster descriptor')
    return descriptor


def publish_cluster(state, descriptor):
    fd, name = tempfile.mkstemp(dir=state, prefix='.cluster-')
    temporary = Path(name)
    try:
        with os.fdopen(fd, 'wb') as stream:
            stream.write(encoded(descriptor) + b'\n')
            stream.flush()
            os.fsync(stream.fileno())
        temporary.replace(state / 'cluster.json')
        directory = os.open(state, os.O_DIRECTORY)
        try:
            os.fsync(directory)
        finally:
            os.close(directory)
    finally:
        temporary.unlink(missing_ok=True)


def environment(state, descriptor):
    env = {'PATH': '/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin', 'HOME': '/root', 'LANG': 'C.UTF-8',
           'KMX_HOME': str(state / 'kmx'), 'KUBECONFIG': descriptor['kubeconfig']}
    if descriptor['backend'] == 'kind':
        env.update(KIND_CLUSTER=descriptor['context'].removeprefix('kind-'), CONTAINER_ENGINE='docker',
                   KIND_EXPERIMENTAL_PROVIDER='docker', DOCKER_HOST='unix://' + descriptor['runtimeSocket'])
    else:
        env['KMX_CLUSTER_DESCRIPTOR'] = str(state / 'cluster.json')
    return env


def k3s_host():
    if __package__:
        from . import k3s_host as host
    else:
        import k3s_host as host
    return host


def node_command(env, node, tool, *args, stream=False):
    if 'KMX_CLUSTER_DESCRIPTOR' in env:
        return [*k3s_host().image_tool(tool), *args]
    return ['docker', 'exec', *(['-i'] if stream else []), node, tool, *args]


def node_inventory(env, manifest):
    if 'KMX_CLUSTER_DESCRIPTOR' in env:
        return k3s_host().inventory(execute, env)
    ids = execute(['docker', 'ps', '-a', '--no-trunc', '--filter', 'label=io.x-k8s.kind.cluster=' + env['KIND_CLUSTER'], '--format', '{{.ID}}'], env=env).splitlines()
    require(len(ids) <= 1 and all(matches(id_, r'[0-9a-f]{64}') for id_ in ids), 'unexpected node inventory')
    if not ids:
        return []
    nodes = json.loads(execute(['docker', 'inspect', *ids], env=env))
    require(len(nodes) == len(ids), 'node inspection incomplete')
    for node in nodes:
        require(node['Id'] in ids and node['Image'] == manifest['node']['configDigest'] and node['Config']['Labels']['io.x-k8s.kind.cluster'] == env['KIND_CLUSTER'], 'node identity mismatch')
    return nodes


def seconds(value):
    """Whole seconds of a Docker or Kubernetes UTC timestamp."""
    require(matches(value, r'\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d{1,9})?Z'), 'invalid timestamp')
    try:
        return int(datetime.strptime(value[:19], '%Y-%m-%dT%H:%M:%S').replace(tzinfo=timezone.utc).timestamp())
    except ValueError as error:
        raise ValueError('invalid timestamp') from error


def ready_since(pod, since):
    """Whether the kubelet reported this pod and every container ready after the `since` second."""
    status = pod.get('status') or {}
    conditions = [c for c in status.get('conditions') or [] if c.get('type') == 'Ready']
    containers = status.get('containerStatuses') or []
    if pod['metadata'].get('deletionTimestamp') or len(conditions) != 1 or conditions[0].get('status') != 'True' or not containers:
        return False
    started = [(c.get('state') or {}).get('running', {}).get('startedAt') for c in containers]
    return (seconds(conditions[0].get('lastTransitionTime')) > since and all(c.get('ready') is True for c in containers)
            and all(s is not None and seconds(s) > since for s in started))


def rolled_out(deployment, replicas):
    """kmx's offline rollout condition on Deployment status: the latest spec, every replica updated and available."""
    status = deployment.get('status') or {}
    return (status.get('observedGeneration', 0) >= deployment['metadata']['generation'] and not status.get('unavailableReplicas')
            and all(status.get(key) == replicas for key in ('updatedReplicas', 'availableReplicas', 'readyReplicas')))


def not_serving(kubectl, env, since, *, rollout=False, workloads=WORKLOADS, probe_api=True):
    """Why CoreDNS or Orka is not yet serving since the node started, or None once it is."""
    step = 'Orka API'
    try:
        for namespace, step in workloads:
            deployment = read_json(execute([*kubectl, '-n', namespace, 'get', 'deployment', step, '-o', 'json'], env=env, timeout=30))
            spec = deployment['spec']
            selector = spec['selector'].get('matchLabels') or {}
            require(selector and not spec['selector'].get('matchExpressions'), 'unsupported workload selector')
            labels = ','.join(key + '=' + value for key, value in sorted(selector.items()))
            pods = read_json(execute([*kubectl, '-n', namespace, 'get', 'pods', '-l', labels, '-o', 'json'], env=env, timeout=30))['items']
            replicas = max(spec.get('replicas', 1), 1)
            if sum(ready_since(pod, since) for pod in pods) < replicas:
                return step + ' not ready'
            # kmx checks this on every install; reuse skips kmx, so it checks the same status here.
            if rollout and not rolled_out(deployment, replicas):
                return step + ' not rolled out'
        if not probe_api:
            return None
        step = 'Orka API'
        answer = read_json(execute([*kubectl, 'get', '--raw=' + ORKA_READYZ], env=env, timeout=30))
    except (ValueError, LookupError, TypeError, AttributeError, subprocess.SubprocessError) as error:
        # A failed or unexpected read is not serving yet; keep only fixed guard text or the type.
        return step + ': ' + (str(error) if type(error) is ValueError else type(error).__name__)
    # Only Orka's API answers this JSON; a stale endpoint can reach another :8080 server.
    return None if isinstance(answer, dict) and answer.get('status') == 'ok' else 'Orka API not ready'


def prebound_serving_check(kubectl, env, since, *, rollout=False):
    options = {'rollout': True} if rollout else {}
    with ThreadPoolExecutor(max_workers=len(WORKLOADS)) as pool:
        checks = [pool.submit(not_serving, kubectl, env, since, workloads=(target,), probe_api=False, **options)
                  for target in WORKLOADS]
        for check in checks:
            if (reason := check.result()) is not None:
                return reason
    return not_serving(kubectl, env, since, workloads=())


def wait_serving(kubectl, env, since, *, prebound=False):
    # Status written before the node last started is stale after a restart, as is kmx's rollout check.
    deadline = time.monotonic() + SERVING_SECONDS
    check = prebound_serving_check if prebound else not_serving
    while (reason := check(kubectl, env, since)) is not None:
        require(time.monotonic() < deadline, 'infrastructure not serving since node start: ' + reason)
        time.sleep(0.25 if prebound and deadline - time.monotonic() > SERVING_SECONDS - 5 else 2)


def exact_image(env, node, row, *, timeout=600, explain=False):
    reference = row['repository'] + '@' + row['manifestDigest']
    # The normalized archive must supply this exact reference; no fallback tag.
    status = json.loads(execute(node_command(env, node, 'crictl', 'inspecti', '-o', 'json', reference), env=env, timeout=timeout, explain=explain))['status']
    require(status['id'] == row['configDigest'] and reference in status['repoDigests'], 'exact CRI image unavailable')


def runtime_answers(env, node):
    """Wait, within bound, until the node's containerd and its CRI image service answer.

    kmx reports the cluster up once the API server serves, but the node's runtime can still be
    starting or restarting then. Returns why it never answered, or None once it does."""
    deadline = time.monotonic() + RUNTIME_SECONDS
    while True:
        try:
            execute(node_command(env, node, 'ctr', '--namespace', 'k8s.io', 'version'), env=env, timeout=30, explain=True)
            execute(node_command(env, node, 'crictl', 'info'), env=env, timeout=30, explain=True)
            return None
        except (ValueError, OSError, subprocess.SubprocessError) as error:
            reason = str(error) if type(error) is ValueError else type(error).__name__
        if time.monotonic() >= deadline:
            return reason
        time.sleep(1)


def run_image_jobs(items, operation):
    """Run `operation` over `items`, at most three at a time.

    After a job fails, no queued item starts; jobs already running finish, and the first failure is raised."""
    pending = iter(items)
    running, failure = set(), None
    with ThreadPoolExecutor(max_workers=3) as workers:
        while True:
            while failure is None and len(running) < 3:
                try:
                    running.add(workers.submit(operation, next(pending)))
                except StopIteration:
                    break
            if not running:
                break
            done, running = wait(running, return_when=FIRST_COMPLETED)
            for job in done:
                if failure is None:
                    failure = job.exception()
    if failure is not None:
        raise failure


def import_image(env, node, name, archive, row, *, local=False):
    """Import one archive into the node and prove the exact image, trying again a bounded number of times.

    Importing the same archive again is harmless; it replaces nothing that is already exact. A
    failure that outlasts every attempt is raised with the node's own explanation."""
    for attempt in range(1, IMPORT_ATTEMPTS + 1):
        try:
            # The runtime answered before the first image; after a failure, wait for it again.
            if attempt > 1 and (reason := runtime_answers(env, node)) is not None:
                raise ValueError('node runtime not answering: ' + reason)
            mode = ('--local', '--skip-digest-for-named') if local and attempt == 1 else ()
            execute(node_command(env, node, 'ctr', '--namespace', 'k8s.io', 'images', 'import', '--all-platforms', '--digests', *mode, '-', stream=True),
                    env=env, stdin=archive, explain=True)
            if 'KMX_CLUSTER_DESCRIPTOR' in env:
                for delay in (0.05, 0.15, 0.3, 0.5):
                    try:
                        exact_image(env, node, row, timeout=5, explain=True)
                        return
                    except (ValueError, subprocess.TimeoutExpired):
                        time.sleep(delay)
            exact_image(env, node, row, explain=True)
            return
        except (ValueError, LookupError, TypeError, OSError, subprocess.SubprocessError) as error:
            reason = str(error) if type(error) is ValueError else type(error).__name__
            if attempt == IMPORT_ATTEMPTS:
                raise ValueError('importing ' + name + ' failed ' + str(IMPORT_ATTEMPTS) + ' times: ' + reason) from error
            print('guest infrastructure: importing ' + name + ' again: ' + reason, file=sys.stderr, flush=True)
            time.sleep(IMPORT_BACKOFF_SECONDS * attempt)


def not_reusable(kubectl, env, since, node, images, *, prebound=False):
    """Why the journaled cluster is not yet serving as the last full run left it, or None once it is.

    Raises when the answer cannot change by waiting: kmx's Orka release is no longer deployed,
    or the node's containerd no longer holds an exact image the full path imported."""
    step = 'Kubernetes API'
    try:
        execute([*kubectl, 'get', '--raw=/readyz'], env=env, timeout=30)
        step = 'node'
        nodes = read_json(execute([*kubectl, 'get', 'nodes', '-o', 'json'], env=env, timeout=30))['items']
        ready = [c for c in (nodes[0].get('status') or {}).get('conditions') or [] if c.get('type') == 'Ready'] if len(nodes) == 1 else []
        if len(ready) != 1 or ready[0].get('status') != 'True':
            return 'node not ready'
        step = 'Orka volumes'
        claims = read_json(execute([*kubectl, '-n', 'orka-system', 'get', 'pvc', '-o', 'json'], env=env, timeout=30))['items']
        if not claims or any((claim.get('status') or {}).get('phase') != 'Bound' for claim in claims):
            return 'Orka volumes not bound'
        step = 'Orka release'
        # Helm's own storage labels; the release payload is never printed.
        listing = execute([*kubectl, '-n', 'orka-system', 'get', 'secrets', '-l', 'owner=helm,name=orka', '-o',
                           r'jsonpath={range .items[*]}{.metadata.labels.version}{" "}{.metadata.labels.status}{"\n"}{end}'], env=env, timeout=30)
    except (ValueError, LookupError, TypeError, AttributeError, subprocess.SubprocessError) as error:
        return step + ': ' + (str(error) if type(error) is ValueError else type(error).__name__)
    revisions = [line.split(' ') for line in listing.splitlines()]
    require(revisions and all(len(r) == 2 and matches(r[0], r'[1-9][0-9]{0,8}') for r in revisions), 'Orka release unknown')
    # As kmx reads it: the latest revision must be deployed, not failed, pending or superseded.
    require(max(revisions, key=lambda r: int(r[0]))[1] == 'deployed', 'Orka release not deployed')
    check = prebound_serving_check if prebound else not_serving
    if (reason := check(kubectl, env, since, rollout=True)) is not None:
        return reason
    # Serving pods show the node's CRI is up, so a missing image is not still starting.
    run_image_jobs(images, lambda row: exact_image(env, node, row, timeout=5))
    return None


def reuse(kmx, mount, kubectl, env, manifest, images, journal):
    """Serve again from the cluster a full run left ready with these exact inputs, or raise."""
    deadline = time.monotonic() + REUSE_SECONDS
    # kmx's own cluster step: it checks the node evidence, kubeconfig binding and credential mount, and repairs nothing.
    execute([*kmx, 'up', '--step', 'cluster', '--offline-bundle', str(BUNDLE), *mount], env=env, timeout=REUSE_SECONDS)
    nodes = node_inventory(env, manifest)
    require([n['Id'] for n in nodes] == journal['nodeIds'] and nodes[0]['State']['Running'], 'cluster node unavailable')
    since = seconds(nodes[0]['State']['StartedAt'])
    prebound = 'KMX_CLUSTER_DESCRIPTOR' in env and manifest['profile'] == k3s_host().PREBOUND_PROFILE
    while (reason := not_reusable([*kubectl, REUSE_READ], env, since, journal['nodeIds'][0], images, prebound=prebound)) is not None:
        require(time.monotonic() < deadline, 'not serving within ' + str(REUSE_SECONDS) + ' s: ' + reason)
        time.sleep(0.25 if prebound and deadline - time.monotonic() > REUSE_SECONDS - 10 else 2)


def verified_inputs(lock):
    """Identity of the lock, executables, kmx manifest, chart and image evidence; not the large archives."""
    validate_lock(lock, production=False)
    tools = {t['name']: t for t in lock['tools']}
    names = (*guest_tool_names(lock), 'kmx-offline-manifest', 'orka-images')

    def verify(name):
        checked_file(BUNDLE, tools[name]['path'], tools[name]['sha256'])

    if guest_engine(lock) == 'k3s-host':
        run_image_jobs(names, verify)
    else:
        for name in names:
            verify(name)
    manifest = read_json((BUNDLE / tools['kmx-offline-manifest']['path']).read_bytes())
    if guest_engine(lock) == 'k3s-host':
        validate_source_offline(lock, manifest)
    require(manifest['profileSha256'] == lock['kmxProfileSha256'] and manifest['kmx']['sha256'] == tools['kmx']['sha256'], 'bundle identity mismatch')
    components = {c['name']: c for c in lock['components']}
    for name, row in [('kind-node', manifest['node'])] + [(r['component'], r) for r in manifest['images']]:
        component = components[name]
        repository = 'docker.io/kindest/node' if name == 'kind-node' and row['repository'] == 'kindest/node' else row['repository']
        require(repository == component['repository'] and all(row[k] == component[k] for k in ('manifestDigest', 'configDigest')), 'native image identity mismatch')
        for path, digest in ((row['manifestPath'], row['manifestDigest']), (row['configPath'], row['configDigest']), (row['indexPath'], row['indexDigest'])):
            checked_file(BUNDLE, path, digest[7:])
    for component in model_images(lock):
        if 'indexPath' in component:
            checked_file(BUNDLE, component['indexPath'], component['indexDigest'][7:])
    checked_file(BUNDLE, manifest['chart']['path'], manifest['chart']['sha256'])
    return manifest, tools, components


def verified_archives(lock, tools, manifest, components):
    """The archives only the full path loads or imports: the node and every application image."""
    archive = tools['k3s-airgap' if guest_engine(lock) == 'k3s-host' else 'kind-node-docker']
    if guest_engine(lock) == 'k3s-host':
        images = [components[r['component']] for r in manifest['images']] + list(model_images(lock))
        checks = [(archive['path'], archive['sha256'])] + [(row['archive'], row['archiveSha256']) for row in images]
        run_image_jobs(checks, lambda item: checked_file(BUNDLE, *item))
        return
    checked_file(BUNDLE, archive['path'], archive['sha256'])
    for name in [r['component'] for r in manifest['images']]:
        checked_file(BUNDLE, components[name]['archive'], components[name]['archiveSha256'])
    for component in model_images(lock):
        checked_file(BUNDLE, component['archive'], component['archiveSha256'])


def bootstrap(lock: dict, state: Path) -> dict:
    with operation_lock(state):
        return initialize(lock, state, require_existing=False)


def resume(lock: dict, state: Path) -> dict:
    with operation_lock(state):
        return initialize(lock, state, require_existing=True)


def reserve_cluster(state, journal):
    fd = os.open(state / 'cluster-create.intent', os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o600)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)
    save(state, journal)


def initialize(lock, state, *, require_existing):
    manifest, tools, components = verified_inputs(lock)
    identity = read_json((state / 'identity.json').read_bytes())
    require(identity['schemaVersion'] == 'bridge-state/v1', 'invalid state identity')
    installation = str(uuid.UUID(identity['installationId']))
    journal_path = state / 'bootstrap.json'
    require(not journal_path.is_symlink(), 'invalid bootstrap journal')
    expected = {'schemaVersion': 'bridge-infrastructure/v1', 'installationId': installation, 'inputIdentity': input_identity(lock)}
    if journal_path.exists():
        journal = read_json(journal_path.read_bytes())
        require(set(journal) == set(expected) | {'phase', 'nodeIds'} and all(journal[k] == v for k, v in expected.items()), 'invalid bootstrap journal identity')
        require(journal['phase'] in PHASES and isinstance(journal['nodeIds'], list) and all(matches(id_, r'[0-9a-f]{64}') for id_ in journal['nodeIds']), 'invalid bootstrap journal phase')
        require(journal['nodeIds'] or journal['phase'] == 'identity-prepared', 'missing journaled node identity')
    else:
        require(not require_existing, 'resume needs existing bootstrap journal')
        journal = {**expected, 'phase': 'identity-prepared', 'nodeIds': []}
    # Only a journal whose last full run reached the end, for this installation and these exact
    # inputs, lets a boot try the existing cluster first. Otherwise hash everything before any command.
    reusable = journal['phase'] == 'infrastructure-ready'
    if not reusable:
        verified_archives(lock, tools, manifest, components)
    engine = guest_engine(lock)
    owned = bool(journal['nodeIds'])
    prebound = engine == 'k3s-host' and manifest['profile'] == k3s_host().PREBOUND_PROFILE
    binding = None
    intent = state / 'cluster-create.intent'
    needs_volumes = prebound and (not owned or os.path.lexists(intent) and not k3s_host().unclaimed_record(state))
    expected_cluster = cluster_descriptor(state, installation, engine)
    saved_cluster = existing_cluster(state, expected_cluster)
    cluster = saved_cluster or expected_cluster
    env = environment(state, cluster)
    execute(['/usr/lib/bridge/check-state'], env=env)
    (state / 'kmx').mkdir(mode=0o700, exist_ok=True)
    if engine == 'k3s-host':
        require(not owned or saved_cluster is not None, 'owned k3s descriptor missing')
        require(owned or not os.path.lexists(intent), 'uncertain k3s creation retained')
        if prebound:
            if owned and needs_volumes:
                require(journal['phase'] in ('identity-prepared', 'cluster-ready')
                        and k3s_host().private_file(intent, 4096) == encoded(dict(expected, nodeIds=journal['nodeIds'])),
                        'invalid pending storage identity')
            k3s_host().prebound_layout(state, cluster, new=needs_volumes)
        if not owned:
            reserve_cluster(state, journal)
        if saved_cluster is None:
            # K3s startup and kmx read the target from this file, so it cannot wait for their checks as kind's does.
            publish_cluster(state, cluster)
            saved_cluster = cluster
        k3s_host().start(state, cluster, BUNDLE, tools['k3s-airgap'], owned, execute, env)
        nodes = node_inventory(env, manifest)
        require(len(nodes) == 1 and nodes[0]['State']['Running'], 'cluster node unavailable')
        if owned:
            require([node['Id'] for node in nodes] == journal['nodeIds'], 'owned k3s node replaced')
            if needs_volumes:
                k3s_host().require_empty_storage(cluster, execute, env)
            elif prebound:
                binding = k3s_host().verify_volumes(state, cluster, execute, env)
                require(binding is None or not reusable, 'local storage claims not recorded')
        else:
            journal['nodeIds'] = [nodes[0]['Id']]
            if prebound:
                k3s_host().write_private(intent, encoded(dict(expected, nodeIds=journal['nodeIds'])))
            save(state, journal)
        if owned and not needs_volumes:
            execute(['kubectl', '--context', cluster['context'], '-n', 'kube-system', 'wait', '--for=create',
                     'deployment/coredns', '--timeout=90s'], env=env, timeout=100)
    else:
        nodes = node_inventory(env, manifest)
        ids = sorted(n['Id'] for n in nodes)
        if journal['nodeIds']:
            require(ids == sorted(journal['nodeIds']), 'owned node identity missing or replaced')
        else:
            require(not nodes, 'unjournaled cluster retained; manual recovery required')
            require(not (state / 'cluster-create.intent').exists(), 'uncertain cluster creation retained; manual recovery required')
        if not journal_path.exists():
            save(state, journal)
        for node in nodes:
            if not node['State']['Running']:
                execute(['docker', 'start', node['Id']], env=env)
    context = cluster['context']
    kmx = ['kmx', '--context', context, 'cluster']
    kubectl = ['kubectl', '--context', context]
    # Select at creation; kmx validates existing mounts on resume, never repairs them.
    mount = ['--credential-mount', 'copilot-v1'] if model_images(lock) else []
    images = [(row['component'], row) for row in manifest['images']]
    images += [(c['name'], c) for c in model_images(lock)]
    if reusable:
        try:
            reuse(kmx, mount, kubectl, env, manifest, [row for _, row in images], journal)
        except (ValueError, LookupError, TypeError, OSError, subprocess.SubprocessError) as error:
            reason = str(error) if type(error) is ValueError else type(error).__name__
            print('guest infrastructure: running every check again: ' + reason, file=sys.stderr, flush=True)
        else:
            if saved_cluster is None:
                publish_cluster(state, cluster)
            print('guest infrastructure: reused the cluster the last full run left ready', file=sys.stderr, flush=True)
            return journal
        # Withdraw the claim before the full path; only its own success restores it.
        journal['phase'] = 'cluster-ready'
        save(state, journal)
        verified_archives(lock, tools, manifest, components)
    if engine == 'kind':
        execute(['docker', 'load', '--input', str(BUNDLE / tools['kind-node-docker']['path'])], env=env)
        if not journal['nodeIds']:
            reserve_cluster(state, journal)
    fresh_k3s = engine == 'k3s-host' and not owned

    def wait_dns_deployment():
        execute(['kubectl', '--context', context, '-n', 'kube-system', 'wait', '--for=create',
                 'deployment/coredns', '--timeout=90s'], env=env, timeout=100)

    def verify_step(step):
        execute([*kmx, 'up', '--step', step, '--offline-bundle', str(BUNDLE), *mount], env=env)

    def verify_cluster():
        if needs_volumes:
            with ThreadPoolExecutor(max_workers=1) as worker:
                deployment = worker.submit(wait_dns_deployment)
                verify_step('bridge-node')
                deployment.result()
        else:
            if fresh_k3s:
                wait_dns_deployment()
            verify_step('cluster')
        current = node_inventory(env, manifest)
        require(len(current) == 1 and current[0]['State']['Running'], 'cluster node unavailable')
        require(not journal['nodeIds'] or journal['nodeIds'] == [current[0]['Id']], 'node identity changed')
        journal.update(nodeIds=[current[0]['Id']], phase='cluster-ready')
        save(state, journal)
        # The guest caches this descriptor, so it appears only once kmx and the node identity check have accepted the cluster.
        if saved_cluster is None:
            publish_cluster(state, cluster)
        if not needs_volumes:
            intent.unlink(missing_ok=True)

    def populate(node):
        if (reason := runtime_answers(env, node)) is not None:
            raise ValueError('node runtime not answering: ' + reason)

        def load(item):
            name, row = item
            import_image(env, node, name, BUNDLE / components[name]['archive'], row, local=fresh_k3s and prebound)

        ordered = sorted(images, key=lambda item: (BUNDLE / components[item[0]]['archive']).stat().st_size, reverse=True)
        run_image_jobs(ordered, load)

    if fresh_k3s:
        node = journal['nodeIds'][0]
        with ThreadPoolExecutor(max_workers=1) as pool:
            imports = pool.submit(populate, node)
            verify_cluster()
            imports.result()
    else:
        verify_cluster()
        node = journal['nodeIds'][0]
        populate(node)
    if fresh_k3s or needs_volumes:
        run_image_jobs(images, lambda item: exact_image(env, node, item[1], timeout=10))
    if needs_volumes:
        binding = k3s_host().provision_volumes(state, cluster, execute, env)
        intent.unlink()
    journal['phase'] = 'cache-verified'
    save(state, journal)
    execute([*kmx, 'orka', 'install', '--provider', '-', '--offline-bundle', str(BUNDLE)], env=env)
    journal['phase'] = 'orka-ready'
    save(state, journal)
    health_check = [*kubectl, 'get', '--raw=/readyz']
    dns_check = [*kubectl, '-n', 'kube-system', 'rollout', 'status', 'deployment/coredns', '--timeout=120s']
    claim_check = [*kubectl, '-n', 'orka-system', 'wait', 'pvc', '--all', '--for=jsonpath={.status.phase}=Bound', '--timeout=120s']
    if prebound:
        with ThreadPoolExecutor(max_workers=4) as pool:
            checks = [pool.submit(execute, command, env=env) for command in (health_check, dns_check, claim_check)]
            inventory = pool.submit(node_inventory, env, manifest)
            for check in checks:
                check.result()
            nodes = inventory.result()
    else:
        execute(health_check, env=env)
        execute(dns_check, env=env)
        execute(claim_check, env=env)
        nodes = node_inventory(env, manifest)
    require([n['Id'] for n in nodes] == journal['nodeIds'] and nodes[0]['State']['Running'], 'cluster node unavailable')
    if prebound:
        k3s_host().verify_volumes(state, cluster, execute, env, created=binding)
    wait_serving([*kubectl, '--request-timeout=10s'], env, seconds(nodes[0]['State']['StartedAt']), prebound=prebound)
    journal['phase'] = 'infrastructure-ready'
    save(state, journal)
    return journal


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('action', choices=('bootstrap', 'resume'))
    parser.add_argument('--lock', type=Path, required=True)
    parser.add_argument('--state', type=Path, default=Path('/var/lib/bridge'))
    args = parser.parse_args()
    try:
        result = (bootstrap if args.action == 'bootstrap' else resume)(load_lock(args.lock), args.state)
    except (ValueError, KeyError, OSError, subprocess.SubprocessError) as error:
        reason = str(error) if type(error) is ValueError else type(error).__name__
        print('guest infrastructure refused: ' + reason + '; retained state', file=sys.stderr)
        return 2
    print(json.dumps({'phase': result['phase'], 'publicationReady': False}))
    return 0


if __name__ == '__main__':
    sys.exit(main())
