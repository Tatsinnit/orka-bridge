import base64
import hashlib
import json
import os
from pathlib import Path
import tempfile
import subprocess
import unittest
import uuid
from unittest.mock import patch

from guest import build, k3s_host as host, lifecycle, lock
from guest.tests import test_lifecycle
from guest.tests.fixtures import encoded
from guest.tests.test_k3s_offline import k3s_inputs
from guest.tests.test_runtime import runtime_inputs


class K3sLifecycleTests(unittest.TestCase):
    def setup_guest(self, arch='arm64'):
        h = test_lifecycle.LifecycleTests('runTest')
        h.setUp()
        self.addCleanup(h.doCleanups)
        source = h.root / 'offline'
        source.mkdir()
        value, h.manifest, models, policy = k3s_inputs(source, arch)
        self.enterContext(patch.object(lock, 'k3s_policy', return_value=policy))
        self.enterContext(patch.object(lock, 'MODEL_IMAGES', models))
        runtime_inputs(source, value)
        h.overlay = h.root / 'os'
        build.stage_rootfs(value, source=source, out=h.overlay)
        h.bundle = h.overlay / 'opt/bridge/bundle'
        h.lock = lock.load_lock(h.bundle / 'inputs.json')
        self.enterContext(patch.object(lifecycle, 'BUNDLE', h.bundle))
        self.start = self.enterContext(patch.object(host, 'start'))
        self.nodes = self.enterContext(patch.object(host, 'inventory', return_value=[
            {'Id': h.node_id, 'State': {'Running': True, 'StartedAt': h.node_started}}]))
        self.wrong = False

        def execute(argv, **kwargs):
            if '--for=create' in argv:
                h.calls.append((argv, kwargs['env']))
                return ''
            if 'inspecti' in argv:
                h.calls.append((argv, kwargs['env']))
                ref = argv[-1]
                item = next(c for c in h.lock['components'] if c['repository'] + '@' + c['manifestDigest'] == ref)
                return json.dumps({'status': {'id': 'bad' if self.wrong else item['configDigest'], 'repoDigests': [ref]}})
            return h.execute(argv, **kwargs)
        self.enterContext(patch.object(lifecycle, 'execute', execute))
        return h

    def check_first_launch(self, arch):
        h = self.setup_guest(arch)
        self.assertFalse((h.overlay / 'usr/local/bin/kind').is_symlink())
        self.assertEqual((h.overlay / 'usr/local/bin/k3s').readlink(), Path('/opt/bridge/bundle/tools/k3s'))
        for name in ('k3s_host.py', 'k3s-versions.json'):
            self.assertTrue((h.overlay / 'opt/bridge/guest' / name).is_file())
        units = h.overlay / 'etc/systemd/system'
        self.assertNotIn('docker', (units / 'bridge-infrastructure.service').read_text())
        self.assertEqual((units / 'docker.service').readlink(), Path('/dev/null'))
        unit = (units / 'bridge-k3s.service').read_text()
        self.assertNotIn('coredns', unit)
        self.assertNotIn('disable-network-policy', unit)
        self.assertEqual(lifecycle.bootstrap(h.lock, h.state)['phase'], 'infrastructure-ready')
        self.start.assert_called_once()
        self.assertFalse(self.start.call_args.args[4])
        cmd = [a for a, _ in h.calls]
        self.assertFalse(any(a[0] in ('docker', 'kind') for a in cmd))
        self.assertTrue(all('DOCKER_HOST' not in e and 'KIND_CLUSTER' not in e for _, e in h.calls))
        self.assertTrue(all(e['KMX_CLUSTER_DESCRIPTOR'] == str(h.state / 'cluster.json') for _, e in h.calls))
        ctx = 'k3s-bridge-' + uuid.UUID(h.installation).hex
        kmx = ['kmx', '--context', ctx, 'cluster']
        addon = ['kubectl', '--context', ctx, '-n', 'kube-system', 'wait', '--for=create',
                 'deployment/coredns', '--timeout=90s']
        self.assertLess(cmd.index(addon), next(i for i, item in enumerate(cmd) if item[0] == 'kmx'))
        self.assertIn(kmx + ['up', '--step', 'cluster', '--offline-bundle', str(h.bundle),
                             '--credential-mount', 'copilot-v1'], cmd)
        install = kmx + ['orka', 'install', '--provider', '-', '--offline-bundle', str(h.bundle)]
        self.assertEqual(cmd.count(install), 1)
        self.assertEqual(sum(a[:2] == ['k3s', 'ctr'] and 'import' in a for a in cmd[:cmd.index(install)]), 7)
        self.assertEqual(sum(a[:2] == ['k3s', 'crictl'] and 'inspecti' in a for a in cmd[:cmd.index(install)]), 7)
        self.assertEqual((h.state / 'cluster.json').stat().st_mode & 0o777, 0o600)
        h.calls.clear()
        self.assertEqual(lifecycle.resume(h.lock, h.state)['phase'], 'infrastructure-ready')
        self.assertTrue(self.start.call_args.args[4])
        self.assertFalse(any('install' in a or 'import' in a for a, _ in h.calls))
        self.assertEqual(sum('inspecti' in a for a, _ in h.calls), 7)
        self.assertTrue(any('secrets' in a for a, _ in h.calls))

    def test_arm64(self):
        self.check_first_launch('arm64')

    def test_amd64(self):
        self.check_first_launch('amd64')

    def test_refuse_unready_node_before_kmx(self):
        h = self.setup_guest()
        self.nodes.side_effect = ValueError('node not ready')
        with self.assertRaisesRegex(ValueError, 'node not ready'):
            lifecycle.bootstrap(h.lock, h.state)
        self.assertFalse(any(a[0] == 'kmx' for a, _ in h.calls))
        with self.assertRaisesRegex(ValueError, 'uncertain'):
            lifecycle.bootstrap(h.lock, h.state)

    def test_ownership_saved_before_kmx(self):
        h = self.setup_guest()
        original = lifecycle.execute

        def fail(argv, **kwargs):
            if argv[0] == 'kmx':
                raise ValueError('kmx interrupted')
            return original(argv, **kwargs)

        with patch.object(lifecycle, 'execute', fail), self.assertRaisesRegex(ValueError, 'interrupted'):
            lifecycle.bootstrap(h.lock, h.state)
        self.assertEqual(json.loads((h.state / 'bootstrap.json').read_bytes())['nodeIds'], [h.node_id])
        self.assertEqual(lifecycle.resume(h.lock, h.state)['phase'], 'infrastructure-ready')
        self.assertTrue(self.start.call_args.args[4])

    def test_delayed_cri_visibility_does_not_repeat_import(self):
        h = self.setup_guest()
        env = {'KMX_CLUSTER_DESCRIPTOR': 'test'}
        with patch.object(lifecycle.time, 'sleep'), patch.object(lifecycle, 'exact_image', side_effect=[ValueError('pending'), None]) as check:
            lifecycle.import_image(env, h.node_id, 'controller', h.bundle, {})
        self.assertEqual(check.call_count, 2)
        self.assertEqual(sum('import' in a for a, _ in h.calls), 1)

    def test_probe_timeout_is_pending_visibility_and_does_not_repeat_import(self):
        h = self.setup_guest()
        env = {'KMX_CLUSTER_DESCRIPTOR': 'test'}
        timeout = subprocess.TimeoutExpired(['crictl'], 5)
        with patch.object(lifecycle.time, 'sleep'), patch.object(lifecycle, 'exact_image', side_effect=[timeout, ValueError('pending'), None]) as check:
            lifecycle.import_image(env, h.node_id, 'controller', h.bundle, {})
        self.assertEqual(check.call_count, 3)
        self.assertEqual(sum('import' in a for a, _ in h.calls), 1)

    def test_refuse_replacement(self):
        h = self.setup_guest()
        lifecycle.bootstrap(h.lock, h.state)
        h.calls.clear()
        self.nodes.return_value[0]['Id'] = 'b' * 64
        with self.assertRaisesRegex(ValueError, 'replaced'):
            lifecycle.resume(h.lock, h.state)
        self.assertFalse(any(a[0] == 'kmx' for a, _ in h.calls))

    def test_no_recovery_over_uncertain_create(self):
        h = self.setup_guest()
        self.start.side_effect = ValueError('interrupted')
        with self.assertRaisesRegex(ValueError, 'interrupted'):
            lifecycle.bootstrap(h.lock, h.state)
        self.assertTrue((h.state / 'cluster-create.intent').is_file())
        with self.assertRaisesRegex(ValueError, 'uncertain'):
            lifecycle.bootstrap(h.lock, h.state)
        self.start.assert_called_once()

    def test_no_boot_over_bad_archive(self):
        h = self.setup_guest()
        next((h.bundle / 'k3s').glob('*.tar.zst')).write_bytes(b'wrong')
        with self.assertRaisesRegex(ValueError, 'checksum'):
            lifecycle.bootstrap(h.lock, h.state)
        self.start.assert_not_called()
        self.assertFalse(h.calls)

    def test_no_install_without_exact_images(self):
        h = self.setup_guest()
        self.wrong = True
        with self.assertRaisesRegex(ValueError, 'exact CRI'):
            lifecycle.bootstrap(h.lock, h.state)
        self.assertFalse(any('install' in a for a, _ in h.calls))
        self.assertEqual(json.loads((h.state / 'bootstrap.json').read_bytes())['phase'], 'cluster-ready')

    def test_no_missing_descriptor_on_resume(self):
        h = self.setup_guest()
        lifecycle.bootstrap(h.lock, h.state)
        (h.state / 'cluster.json').unlink()
        self.start.reset_mock()
        with self.assertRaisesRegex(ValueError, 'descriptor missing'):
            lifecycle.resume(h.lock, h.state)
        self.start.assert_not_called()


class HostBindingTests(unittest.TestCase):
    def test_package_filter_keeps_kind_and_drops_only_standalone_engines(self):
        for name in ('containerd', 'docker.io', 'runc'):
            self.assertTrue(build.include_package({}, name))
            self.assertFalse(build.include_package({'engine': 'k3s-host'}, name))
        for name in ('iptables', 'ca-certificates', 'kmod', 'udev', 'tini', 'python3'):
            self.assertTrue(build.include_package({'engine': 'k3s-host'}, name))

    def test_existing_authority_verified_before_server_start(self):
        with tempfile.TemporaryDirectory() as tmp:
            state = Path(tmp).resolve()
            server = state / 'k3s/server'
            (server / 'tls').mkdir(parents=True)
            (server / 'db').mkdir()
            database = server / 'db/state.db'
            host.write_private(database, b'fixture')
            ca = server / 'tls/server-ca.crt'
            host.write_private(ca, b'authority')
            descriptor = lifecycle.cluster_descriptor(state, str(uuid.uuid4()), 'k3s-host')
            expected = {'current-context': descriptor['context'], 'clusters': [{'name': 'default',
                        'cluster': {'server': host.ENDPOINT,
                                    'certificate-authority-data': base64.b64encode(b'authority').decode()}}]}
            host.write_private(state / 'kubeconfig', encoded(expected))
            self.assertEqual(host.verify_state(state, descriptor), expected)
            host.write_private(ca, b'replaced')
            with self.assertRaisesRegex(ValueError, 'identity changed'):
                host.verify_state(state, descriptor)
            host.write_private(ca, b'authority')
            database.unlink()
            database.symlink_to(ca)
            with self.assertRaisesRegex(ValueError, 'redirected'):
                host.verify_state(state, descriptor)

    def layout(self, root):
        self.addCleanup(os.umask, os.umask(0o022))
        state = root / 'state'
        state.mkdir()
        self.enterContext(patch.object(host, 'DATA', root / 'rancher'))
        self.enterContext(patch.object(host, 'KUBELET', root / 'kubelet'))
        self.enterContext(patch.object(host, 'NODE', root / 'node'))
        self.enterContext(patch.object(host, 'RUN', root))
        return state

    def mounts(self, calls):
        def execute(argv, **kwargs):
            calls.append(argv)
            if argv[:2] == ['mount', '--bind']:
                target = Path(argv[3])
                (target.rmdir if target.is_dir() else target.unlink)()
                target.symlink_to(argv[2])
            return ''
        return execute

    def test_first_start_binds_every_state_directory(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            state = self.layout(root)
            calls = []
            host.bind_state(state, self.mounts(calls), {})
            self.assertEqual([['mount', '--bind', str(state / name), str(root / target)] for name, target in
                              (('k3s', 'rancher'), ('kubelet', 'kubelet'), ('node', 'node'))], calls)
            for name in ('k3s', 'kubelet', 'node'):
                self.assertEqual((state / name).stat().st_mode & 0o777, 0o700)

    def test_owned_reuse_of_already_bound_state_mounts_nothing(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            state = self.layout(root)
            for name, constant in (('k3s', 'DATA'), ('kubelet', 'KUBELET'), ('node', 'NODE')):
                self.enterContext(patch.object(host, constant, state / name))
            calls = []
            host.bind_state(state, self.mounts(calls), {})
            self.assertEqual([], calls)

    def test_foreign_or_nonempty_bind_targets_are_refused_before_mounting(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            state = self.layout(root)
            (root / 'kubelet').mkdir()
            (root / 'kubelet/pods').write_text('foreign')
            calls = []
            with self.assertRaisesRegex(ValueError, 'foreign k3s bind target'):
                host.bind_state(state, self.mounts(calls), {})
            self.assertNotIn('kubelet', ' '.join(' '.join(call) for call in calls))

    def start(self, root, state, *, owned, calls):
        bundle = root / 'bundle'
        bundle.mkdir(exist_ok=True)
        archive = bundle / 'k3s-airgap.tar'
        archive.write_bytes(b'images')
        tool = {'path': archive.name, 'sha256': hashlib.sha256(b'images').hexdigest()}
        descriptor = lifecycle.cluster_descriptor(state, str(uuid.uuid4()), 'k3s-host')
        ca = b'authority'
        # The state directory is the data directory, as when it is already bound.
        self.enterContext(patch.object(host, 'DATA', state / 'k3s'))
        config = {'apiVersion': 'v1', 'kind': 'Config', 'current-context': 'default',
                  'clusters': [{'name': 'default', 'cluster': {'server': host.ENDPOINT, 'certificate-authority-data': base64.b64encode(ca).decode()}}],
                  'users': [{'name': 'default', 'user': {'client-certificate-data': 'x', 'client-key-data': 'y'}}],
                  'contexts': [{'name': 'default', 'context': {'cluster': 'default', 'user': 'default'}}]}
        if owned:
            self.enterContext(patch.object(host, 'verify_state', return_value={
                'current-context': descriptor['context'], 'clusters': config['clusters']}))
        mounts = self.mounts(calls)
        def execute(argv, **kwargs):
            if argv[0] == 'systemctl':
                calls.append(argv)
                (state / 'k3s/server/tls').mkdir(parents=True, exist_ok=True)
                host.write_private(state / 'k3s/server/tls/server-ca.crt', ca)
                host.write_private(root / 'k3s.yaml', b'{}')
                os.chmod(root / 'k3s.yaml', 0o600)
                return ''
            if argv[0] == 'kubectl':
                return encoded(config).decode()
            return mounts(argv, **kwargs)
        return descriptor, lambda: host.start(state, descriptor, bundle, tool, owned, execute, {})

    def test_first_start_refuses_existing_state_and_an_extra_image_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            state = self.layout(root)
            (state / 'k3s').mkdir()
            calls = []
            _, run = self.start(root, state, owned=False, calls=calls)
            with self.assertRaisesRegex(ValueError, 'unjournaled k3s state'):
                run()
            self.assertEqual([], calls)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            state = self.layout(root)
            calls = []
            _, run = self.start(root, state, owned=True, calls=calls)
            images = state / 'k3s/agent/images'
            images.mkdir(parents=True)
            (images / 'extra.tar').write_bytes(b'x')
            with self.assertRaisesRegex(ValueError, 'unverified k3s images'):
                run()
            self.assertNotIn(['systemctl', 'start', host.UNIT], calls)

    def test_start_binds_the_archive_read_only_and_writes_the_selected_kubeconfig(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            state = self.layout(root)
            calls = []
            descriptor, run = self.start(root, state, owned=False, calls=calls)
            with patch.object(host, 'private_file', wraps=host.private_file):
                run()
            archive = state / 'k3s/agent/images/k3s-airgap.tar'
            self.assertIn(['mount', '--bind', str(root / 'bundle/k3s-airgap.tar'), str(archive)], calls)
            self.assertIn(['mount', '-o', 'remount,bind,ro', str(archive)], calls)
            self.assertLess(calls.index(['mount', '-o', 'remount,bind,ro', str(archive)]), calls.index(['systemctl', 'start', host.UNIT]))
            self.assertEqual(json.loads((state / 'kubeconfig').read_bytes())['current-context'], descriptor['context'])

    def test_a_nonempty_archive_target_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            state = self.layout(root)
            calls = []
            _, run = self.start(root, state, owned=True, calls=calls)
            images = state / 'k3s/agent/images'
            images.mkdir(parents=True)
            (images / 'k3s-airgap.tar').write_bytes(b'foreign')
            with self.assertRaisesRegex(ValueError, 'unexpected k3s archive target'):
                run()

    def test_exact_loopback_config_and_single_context(self):
        ca = b'synthetic authority'
        source = {'apiVersion': 'v1', 'kind': 'Config', 'current-context': 'default',
                  'clusters': [{'name': 'default', 'cluster': {'server': host.ENDPOINT,
                    'certificate-authority-data': base64.b64encode(ca).decode()}}],
                  'users': [{'name': 'default', 'user': {'client-certificate-data': 'fixture', 'client-key-data': 'fixture'}}],
                  'contexts': [{'name': 'default', 'context': {'cluster': 'default', 'user': 'default'}}]}
        result = json.loads(host.kubeconfig(encoded(source), 'selected', ca))
        self.assertEqual(result['current-context'], result['contexts'][0]['name'])
        self.assertEqual(result['current-context'], 'selected')
        for change in (lambda x: x['clusters'][0]['cluster'].update(server='https://example.invalid'),
                       lambda x: x['users'][0]['user'].update({'exec': {}}),
                       lambda x: x['clusters'][0]['cluster'].update({'insecure-skip-tls-verify': True}),
                       lambda x: x['contexts'].append(x['contexts'][0]),
                       lambda x: x['contexts'][0]['context'].update(user='someone-else')):
            bad = json.loads(encoded(source))
            change(bad)
            with self.assertRaises(ValueError):
                host.kubeconfig(encoded(bad), 'selected', ca)
        with self.assertRaises(ValueError):
            host.kubeconfig(encoded(source), 'selected', b'different authority')

    def test_observed_boot_and_node_must_match(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            machine = uuid.uuid4()
            boot = str(uuid.uuid4())
            descriptor = lifecycle.cluster_descriptor(root, str(machine), 'k3s-host')
            lifecycle.publish_cluster(root, descriptor)
            env = lifecycle.environment(root, descriptor)
            self.enterContext(patch.object(host, 'RUN', root))
            self.enterContext(patch.object(host, 'DATA', root))
            self.enterContext(patch.object(host, 'BOOT', root / 'boot_id'))
            host.write_private(root / 'boot_id', boot.encode())
            host.write_private(root / 'boot.json', encoded({'installationId': str(machine), 'hostUtc': 1234}))
            (root / 'server/tls').mkdir(parents=True)
            host.write_private(root / 'server/tls/server-ca.crt', b'fixture')
            node = {'metadata': {'name': descriptor['nodeName'], 'uid': str(uuid.uuid4())},
                    'status': {'nodeInfo': {'bootID': boot, 'machineID': machine.hex},
                               'conditions': [{'type': 'Ready', 'status': 'True'}]}}
            def run(*args, **kwargs):
                return encoded({'items': [node]})
            identity = host.inventory(run, env)[0]['Id']
            self.assertEqual(len(identity), 64)
            node['metadata']['uid'] = str(uuid.uuid4())
            self.assertNotEqual(identity, host.inventory(run, env)[0]['Id'])
            node['status']['nodeInfo']['machineID'] = uuid.uuid4().hex
            with self.assertRaisesRegex(ValueError, 'foreign'):
                host.inventory(run, env)
