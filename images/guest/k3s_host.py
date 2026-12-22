import base64
import hashlib
import os
from pathlib import Path
import stat
import tempfile
import time
import uuid

if __package__:
    from .cache import encoded
    from .lock import checked_file, read_json, require
else:
    from cache import encoded
    from lock import checked_file, read_json, require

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


def start(state, descriptor, bundle, tool, owned, execute, env):
    source = checked_file(bundle, tool['path'], tool['sha256'])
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
    args = ['kubectl', '--context', descriptor['context'], '--request-timeout=5s', 'get', 'nodes', '-o', 'json']
    current = BOOT.read_text().strip()
    deadline = time.monotonic() + 120
    while True:
        try:
            response = execute(args, env=env, timeout=10)
        except ValueError:
            response = '{"items":[]}'
        nodes = read_json(response)['items']
        require(len(nodes) <= 1, 'unexpected k3s nodes')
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
        time.sleep(1)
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
