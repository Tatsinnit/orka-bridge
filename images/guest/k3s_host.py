import base64
from concurrent.futures import ThreadPoolExecutor
import hashlib
import os
from pathlib import Path
import stat
import tempfile
import time
import uuid

if __package__:
    from .cache import encoded
    from .lock import PREBOUND_PROFILE, check_airgap_service, checked_file, read_json, require
else:
    from cache import encoded
    from lock import PREBOUND_PROFILE, check_airgap_service, checked_file, read_json, require

RUN = Path('/run/bridge')
DATA = Path('/var/lib/rancher/k3s')
KUBELET = Path('/var/lib/kubelet')
NODE = Path('/etc/rancher/node')
BOOT = Path('/proc/sys/kernel/random/boot_id')
RUNTIME = '/run/k3s/containerd/containerd.sock'
UNIT = 'bridge-k3s.service'
ENDPOINT = 'https://127.0.0.1:6443'


def private_file(path, limit, *, public=False):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_NOCTTY)
    with os.fdopen(fd, 'rb') as stream:
        meta = os.fstat(fd)
        require(stat.S_ISREG(meta.st_mode) and meta.st_uid == os.geteuid() and meta.st_nlink == 1
                and not meta.st_mode & (0o022 if public else 0o077), 'unsafe k3s file')
        data = stream.read(limit + 1)
    require(0 < len(data) <= limit, 'invalid k3s file size')
    return data


def write_private(path, data):
    fd, name = tempfile.mkstemp(dir=path.parent)
    try:
        with os.fdopen(fd, 'wb') as stream:
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(name, path)
        directory = os.open(path.parent, os.O_DIRECTORY)
        try:
            os.fsync(directory)
        finally:
            os.close(directory)
    finally:
        Path(name).unlink(missing_ok=True)


def kubeconfig(raw, context, authority):
    config = read_json(raw)
    require(config.get('apiVersion') == 'v1' and config.get('kind') == 'Config'
            and config['current-context'] == 'default', 'unexpected k3s kubeconfig')
    for group in ('clusters', 'users', 'contexts'):
        require(len(config[group]) == 1 and config[group][0]['name'] == 'default', 'unexpected k3s entries')
    cluster = config['clusters'][0]['cluster']
    auth = config['users'][0]['user']
    require(set(cluster) == {'certificate-authority-data', 'server'} and cluster['server'] == ENDPOINT
            and base64.b64decode(cluster['certificate-authority-data'], validate=True) == authority,
            'k3s endpoint or authority mismatch')
    require(set(auth) == {'client-certificate-data', 'client-key-data'}
            and all(isinstance(value, str) and value for value in auth.values()), 'unexpected k3s authentication')
    require(config['contexts'][0]['context'] == {'cluster': 'default', 'user': 'default'}, 'unexpected k3s binding')
    return encoded({'apiVersion': 'v1', 'kind': 'Config', 'current-context': context,
                    'clusters': [{'name': 'default', 'cluster': cluster}],
                    'users': [{'name': 'default', 'user': auth}],
                    'contexts': [{'name': context, 'context': {'cluster': 'default', 'user': 'default'}}]})


def bind_state(state, execute, env):
    for name, target in (('k3s', DATA), ('kubelet', KUBELET), ('node', NODE)):
        origin = state / name
        origin.mkdir(mode=0o700, exist_ok=True)
        target.mkdir(mode=0o700, parents=True, exist_ok=True)
        for directory in (origin, target):
            meta = directory.lstat()
            require(stat.S_ISDIR(meta.st_mode) and meta.st_uid == os.geteuid()
                    and not meta.st_mode & 0o022, 'unsafe k3s state directory')
        require(origin.stat().st_dev == state.stat().st_dev, 'foreign k3s state directory')
        if not target.samefile(origin):
            require(not next(target.iterdir(), None) and not target.is_mount(), 'foreign k3s bind target')
            execute(['mount', '--bind', str(origin), str(target)], env=env, timeout=10)
        require(target.samefile(origin), 'incorrect k3s state binding')


def verify_state(state, descriptor):
    root = state / 'k3s'
    database = root / 'server/db/state.db'
    authority = root / 'server/tls/server-ca.crt'
    for path in (database, authority):
        require(path.resolve() == path and path.is_file() and path.stat().st_dev == state.stat().st_dev,
                'missing or redirected k3s state')
    meta = database.lstat()
    require(meta.st_size > 0 and meta.st_nlink == 1 and meta.st_uid == os.geteuid()
            and not meta.st_mode & 0o022, 'unsafe k3s database')
    ca = private_file(authority, 65536, public=True)
    previous = read_json(private_file(state / 'kubeconfig', 65536))
    expected = {'name': 'default', 'cluster': {'server': ENDPOINT,
                'certificate-authority-data': base64.b64encode(ca).decode('ascii')}}
    require(previous['clusters'] == [expected] and previous['current-context'] == descriptor['context'],
            'k3s cluster identity changed')
    return previous


def configure_shutdown():
    directory = DATA
    device = directory.stat().st_dev
    for name in ('agent', 'etc', 'kubelet.conf.d'):
        directory /= name
        directory.mkdir(mode=0o700, exist_ok=True)
        meta = directory.lstat()
        require(stat.S_ISDIR(meta.st_mode) and meta.st_uid == os.geteuid() and not meta.st_mode & 0o022
                and meta.st_dev == device, 'unsafe kubelet directory')
    policy = directory / '20-bridge.conf'
    defaults = directory / '00-k3s-defaults.conf'
    require(set(directory.iterdir()) <= {policy, defaults}, 'unexpected kubelet configuration')
    if os.path.lexists(defaults):
        private_file(defaults, 65536)
    data = encoded({'apiVersion': 'kubelet.config.k8s.io/v1beta1', 'kind': 'KubeletConfiguration',
                    'shutdownGracePeriod': '10s', 'shutdownGracePeriodCriticalPods': '2s'})
    if os.path.lexists(policy):
        require(private_file(policy, 4096) == data, 'changed kubelet policy')
    else:
        write_private(policy, data)


def start(state, descriptor, bundle, tool, owned, execute, env):
    source = checked_file(bundle, tool['path'], tool['sha256'])
    unit = private_file(Path('/etc/systemd/system') / UNIT, 65536, public=True)
    check_airgap_service(tool, unit, source.stat().st_size)
    if owned:
        previous = verify_state(state, descriptor)
    else:
        require(not any(os.path.lexists(state / name) for name in ('k3s', 'node', 'kubelet', 'kubeconfig')),
                'unjournaled k3s state')
    bind_state(state, execute, env)
    images = DATA / 'agent/images'
    images.mkdir(mode=0o700, parents=True, exist_ok=True)
    require(images.resolve() == images, 'unsafe k3s image directory')
    archive = images / source.name
    if not owned:
        archive.touch(mode=0o600, exist_ok=False)
    require(set(images.iterdir()) == {archive} and stat.S_ISREG(archive.lstat().st_mode), 'unverified k3s images')
    if not archive.samefile(source):
        meta = archive.lstat()
        require(meta.st_size == 0 and meta.st_uid == os.geteuid() and meta.st_nlink == 1
                and not meta.st_mode & 0o077, 'unexpected k3s archive target')
        execute(['mount', '--bind', str(source), str(archive)], env=env, timeout=10)
    require(archive.samefile(source), 'incorrect k3s archive binding')
    execute(['mount', '-o', 'remount,bind,ro', str(archive)], env=env, timeout=10)
    write_private(RUN / 'k3s.env', ('K3S_NODE_NAME=' + descriptor['nodeName'] + '\n').encode())
    configure_shutdown()
    execute(['systemctl', 'start', UNIT], env=env, timeout=180)
    config = RUN / 'k3s.yaml'
    private_file(config, 65536)
    ca = private_file(DATA / 'server/tls/server-ca.crt', 65536, public=True)
    raw = execute(['kubectl', '--kubeconfig', str(config), 'config', 'view', '--raw', '-o', 'json'], env=env, timeout=10)
    selected = kubeconfig(raw, descriptor['context'], ca)
    if owned:
        require(previous['clusters'] == read_json(selected)['clusters']
                and previous['current-context'] == descriptor['context'], 'k3s cluster identity changed')
    write_private(state / 'kubeconfig', selected)


def inventory(execute, env):
    descriptor = read_json(private_file(Path(env['KMX_CLUSTER_DESCRIPTOR']), 4096))
    args = ['kubectl', '--context', descriptor['context'], '--request-timeout=5s', 'get', '--raw=/api/v1/nodes?limit=2']
    current = BOOT.read_text().strip()
    deadline = time.monotonic() + 120
    while True:
        try:
            response = execute(args, env=env, timeout=10)
        except ValueError:
            response = '{"items":[]}'
        listing = read_json(response)
        nodes = listing['items']
        require(not listing.get('metadata', {}).get('continue') and len(nodes) <= 1, 'unexpected k3s nodes')
        if nodes:
            node = nodes[0]
            metadata, status = node['metadata'], node['status']
            require(metadata['name'] == descriptor['nodeName'] and not metadata.get('deletionTimestamp'),
                    'k3s node name differs')
            info = status.get('nodeInfo', {})
            if info.get('bootID') == current:
                require(info['machineID'] == uuid.UUID(descriptor['installationId']).hex,
                        'foreign k3s machine')
                ready = [c for c in status.get('conditions', []) if c['type'] == 'Ready']
                if len(ready) == 1 and ready[0]['status'] == 'True':
                    break
        require(time.monotonic() < deadline, 'k3s node not ready for this boot')
        time.sleep(0.2 if deadline - time.monotonic() > 110 else 1)
    uid = uuid.UUID(metadata['uid'])
    require(uid.int != 0, 'empty k3s node identity')
    ca = private_file(DATA / 'server/tls/server-ca.crt', 65536, public=True)
    identity = hashlib.sha256(uuid.UUID(descriptor['installationId']).bytes + uid.bytes + ca).hexdigest()
    boot = read_json(private_file(RUN / 'boot.json', 16384))
    require(boot['installationId'] == descriptor['installationId'] and type(boot['hostUtc']) is int
            and boot['hostUtc'] > 0, 'unexpected boot identity')
    return [{'Id': identity, 'State': {'Running': True,
                                      'StartedAt': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(boot['hostUtc']))}}]


def image_tool(tool):
    if tool == 'ctr':
        return ['k3s', 'ctr', '--address', RUNTIME]
    require(tool == 'crictl', 'unknown runtime command')
    endpoint = 'unix://' + RUNTIME
    return ['k3s', 'crictl', '--runtime-endpoint', endpoint, '--image-endpoint', endpoint]


VOLUMES = {
    'orka-store-local': ('orka-api-store', '1Gi'),
    'orka-publisher-local': ('orka-api-workspace-publisher', '2Gi'),
}
NAMESPACE = 'orka-system'
OWNER = 65532


def sync_directory(path):
    fd = os.open(path, os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def unclaimed(binding):
    """Whether these volumes were created before Orka's claims bound them."""
    return all(row['claim'] is None for row in binding['volumes'].values())


def unclaimed_record(state):
    record = state / 'local-pvs.json'
    return os.path.lexists(record) and unclaimed(read_json(private_file(record, 4096)))


def prebound_layout(state, cluster, *, new):
    parent = state / 'local-pvs'
    record = state / 'local-pvs.json'
    root = state.lstat()
    require(state.resolve() == state and stat.S_ISDIR(root.st_mode) and root.st_uid == os.geteuid()
            and not root.st_mode & 0o022, 'unsafe local storage root')
    if new:
        require(not os.path.lexists(parent) and not os.path.lexists(record), 'unexpected local storage')
        return None
    metadata = parent.lstat()
    require(stat.S_ISDIR(metadata.st_mode) and metadata.st_uid == os.geteuid()
            and stat.S_IMODE(metadata.st_mode) == 0o700 and metadata.st_dev == root.st_dev,
            'unsafe local storage parent')
    require(set(p.name for p in parent.iterdir()) == set(VOLUMES), 'unexpected local storage directories')
    mounts = [line.split()[4] for line in Path('/proc/self/mountinfo').read_text().splitlines()]
    require(not any(path == str(parent) or path.startswith(str(parent) + '/') for path in mounts),
            'mounted local storage path')
    saved = read_json(private_file(record, 4096))
    require(set(saved) == {'installationId', 'volumes'} and saved['installationId'] == cluster['installationId']
            and set(saved['volumes']) == set(VOLUMES), 'unexpected local storage identity')
    for name, row in saved['volumes'].items():
        folder = parent / name
        meta = folder.lstat()
        require(stat.S_ISDIR(meta.st_mode) and meta.st_dev == root.st_dev and meta.st_ino == row['inode']
                and meta.st_uid == meta.st_gid == OWNER and stat.S_IMODE(meta.st_mode) in (0o700, 0o2770),
                'unsafe retained local storage')
        for field in ('volume', 'claim'):
            if field == 'claim' and unclaimed(saved):
                continue
            require(str(uuid.UUID(row[field])) == row[field] and uuid.UUID(row[field]).int != 0,
                    'invalid retained UID')
    return saved


def volume_spec(state, cluster, name):
    claim, size = VOLUMES[name]
    node = {'key': 'kubernetes.io/hostname', 'operator': 'In', 'values': [cluster['nodeName']]}
    affinity = {'required': {'nodeSelectorTerms': [{'matchExpressions': [node]}]}}
    return {'capacity': {'storage': size}, 'accessModes': ['ReadWriteOnce'], 'storageClassName': '',
            'persistentVolumeReclaimPolicy': 'Retain', 'volumeMode': 'Filesystem',
            'local': {'path': str(state / 'local-pvs' / name)}, 'nodeAffinity': affinity,
            'claimRef': {'namespace': NAMESPACE, 'name': claim}}


def require_empty_storage(cluster, execute, env):
    kubectl = ['kubectl', '--context', cluster['context'], '--request-timeout=10s']
    with ThreadPoolExecutor(max_workers=4) as pool:
        checks = [
            pool.submit(execute, [*kubectl, *args, '--ignore-not-found', '-o', 'name'], env=env, timeout=15)
            for name, (claim, _) in VOLUMES.items()
            for args in (['get', 'pv', name], ['-n', NAMESPACE, 'get', 'pvc', claim])
        ]
        for check in checks:
            require(not check.result().strip(), 'pre-existing storage resources')


def provision_volumes(state, cluster, execute, env):
    prebound_layout(state, cluster, new=True)
    require_empty_storage(cluster, execute, env)
    kubectl = ['kubectl', '--context', cluster['context'], '--request-timeout=10s']
    parent = state / 'local-pvs'
    parent.mkdir(mode=0o700)
    sync_directory(state)
    volumes = {}
    for name in VOLUMES:
        folder = parent / name
        folder.mkdir(mode=0o700)
        fd = os.open(folder, os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            os.fchown(fd, OWNER, OWNER)
            inode = os.fstat(fd).st_ino
            os.fsync(fd)
        finally:
            os.close(fd)
        sync_directory(parent)
        data = {'apiVersion': 'v1', 'kind': 'PersistentVolume', 'metadata': {'name': name,
                'annotations': {'bridge.orka.ai/installation': cluster['installationId']}},
                'spec': volume_spec(state, cluster, name)}
        with tempfile.NamedTemporaryFile(dir=RUN) as source:
            source.write(encoded(data))
            source.flush()
            response = read_json(execute([*kubectl, 'create', '-f', '-', '-o', 'json'],
                                         env=env, stdin=source.name, timeout=15))
        check_volume(response, data['spec'], cluster, name, None)
        volumes[name] = {'inode': inode, 'volume': response['metadata']['uid'], 'claim': None}
    binding = {'installationId': cluster['installationId'], 'volumes': volumes}
    # Recorded before the install that claims them, so an interrupted first run can find these volumes again.
    write_private(state / 'local-pvs.json', encoded(binding))
    return binding


def verify_unclaimed(state, cluster, execute, env, binding):
    for name, row in binding['volumes'].items():
        volume = read_json(execute(['kubectl', '--context', cluster['context'], '--request-timeout=10s', 'get', 'pv', name, '-o', 'json'],
                                   env=env, timeout=15))
        require(volume['metadata']['uid'] == row['volume'], 'local volume binding changed')
        # An interrupted install may already have bound its claim; the check after install verifies that claim.
        check_volume(volume, volume_spec(state, cluster, name), cluster, name, volume['spec']['claimRef'].get('uid'))


def check_volume(volume, expected, cluster, name, claim_uid):
    meta, spec = volume['metadata'], volume['spec']
    require(volume['kind'] == 'PersistentVolume' and meta['name'] == name
            and meta['annotations']['bridge.orka.ai/installation'] == cluster['installationId']
            and not meta.get('deletionTimestamp'), 'foreign local volume')
    require(not (set(spec) - set(expected)) and spec.get('storageClassName', '') == ''
            and all(spec.get(k) == v for k, v in expected.items() if k not in ('claimRef', 'storageClassName')),
            'incompatible local volume')
    ref = spec['claimRef']
    require(all(ref.get(k) == v for k, v in expected['claimRef'].items()) and ref.get('uid') == claim_uid,
            'unexpected local claim reference')


def verify_volumes(state, cluster, execute, env, created=None):
    """Check the volumes and claims. Returns the binding when no claim is recorded yet; pass it as `created` after the install."""
    binding = created or prebound_layout(state, cluster, new=False)
    if created is None and unclaimed(binding):
        verify_unclaimed(state, cluster, execute, env, binding)
        return binding
    kubectl = ['kubectl', '--context', cluster['context'], '--request-timeout=10s']
    with ThreadPoolExecutor(max_workers=4) as pool:
        reads = {}
        for name, (claim, _) in VOLUMES.items():
            reads[name] = (
                pool.submit(execute, [*kubectl, 'get', 'pv', name, '-o', 'json'], env=env, timeout=15),
                pool.submit(execute, [*kubectl, '-n', NAMESPACE, 'get', 'pvc', claim, '-o', 'json'], env=env, timeout=15),
            )
        results = {name: (read_json(pv.result()), read_json(pvc.result())) for name, (pv, pvc) in reads.items()}
    for name, (claim, capacity) in VOLUMES.items():
        row = binding['volumes'][name]
        pv, pvc = results[name]
        meta, spec = pvc['metadata'], pvc['spec']
        require(pvc['kind'] == 'PersistentVolumeClaim' and meta['namespace'] == NAMESPACE and meta['name'] == claim
                and not meta.get('deletionTimestamp') and meta['annotations'].get('meta.helm.sh/release-name') == 'orka'
                and meta['annotations'].get('meta.helm.sh/release-namespace') == NAMESPACE
                and meta['labels'].get('app.kubernetes.io/managed-by') == 'Helm', 'foreign local claim')
        require(pvc['status']['phase'] == pv['status']['phase'] == 'Bound' and spec['storageClassName'] == ''
                and spec['accessModes'] == ['ReadWriteOnce'] and spec['volumeMode'] == 'Filesystem'
                and spec['volumeName'] == name and spec['resources']['requests']['storage'] == capacity
                and pv['metadata']['uid'] == row['volume'], 'local volume binding changed')
        check_volume(pv, volume_spec(state, cluster, name), cluster, name, meta['uid'])
        if created is not None:
            row['claim'] = meta['uid']
        require(row['claim'] == meta['uid'], 'local claim replaced')
    if created is not None:
        write_private(state / 'local-pvs.json', encoded(binding))
        prebound_layout(state, cluster, new=False)
    return None
