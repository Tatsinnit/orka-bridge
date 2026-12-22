import importlib
import json
import os
import re
import subprocess
import tempfile
import time
import unittest
import uuid
from pathlib import Path
from threading import Barrier, Event, Lock, Timer
from types import SimpleNamespace
from unittest.mock import patch

from guest.offline import stage_bundle
from guest.tests.fixtures import encoded
from guest.tests.test_offline import native_inputs, SYNTHETIC_PROFILE
from guest.lock import VERSIONS

ORKA_READYZ = '--raw=/api/v1/namespaces/orka-system/services/http:orka-api:api/proxy/readyz'
REUSE_READ = '--request-timeout=5s'


class LifecycleTests(unittest.TestCase):
    def setUp(self):
        policy = patch.dict(VERSIONS, {'sourceOfflineProfile': SYNTHETIC_PROFILE})
        policy.start()
        self.addCleanup(policy.stop)
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.value, self.manifest = native_inputs(self.root)
        self.bundle = self.root / 'bundle'
        stage_bundle(self.value, source=self.root, out=self.bundle)
        self.lock = json.loads((self.bundle / 'inputs.json').read_bytes())
        self.state = self.root / 'state'
        self.state.mkdir(mode=0o700)
        self.installation = str(uuid.uuid4())
        (self.state / 'identity.json').write_bytes(encoded({'schemaVersion': 'bridge-state/v1', 'installationId': self.installation}))
        self.calls = []
        self.node_id = 'a' * 64
        self.has_node = False
        self.running = True
        self.fail_command = None
        self.create_then_fail = False
        self.node_started = '2026-11-05T00:20:00.123456789Z'
        self.next_start = None
        self.selector_extra = {}
        self.pod_time = '2026-11-05T00:20:30Z'
        self.orka_answer = '{"status":"ok","checks":{"store":"ok","kubernetes":"ok"}}'
        self.now = 0.0
        self.sleeps = []
        self.on_sleep = None
        self.pod_overrides = {}
        # The cluster a full run left ready, as reuse reads it.
        self.node_ready = 'True'
        self.claims = ['Bound']
        self.releases = '1 deployed\n'
        self.status_overrides = {}
        self.fail_once = None
        self.reuse_api_down = False
        self.journal_at = {}
        self.missing_images = set()
        # Failures the node's image tools give, in order: one per import, and per runtime probe.
        self.import_lock = Lock()
        self.import_failures = []
        self.runtime_failures = 0
        self.explained = []
        self.replicas: dict[tuple[str, str], int | None] = {('kube-system', 'coredns'): 2, ('orka-system', 'orka-api-controller'): 1,
                         ('orka-system', 'orka-api-workspace-publisher'): 1, ('orka-system', 'orka-api-scm-egress-proxy'): 1}
        try:
            self.api = importlib.import_module('guest.lifecycle')
        except ModuleNotFoundError:
            self.fail('guest lifecycle missing')
        self.addCleanup(patch.stopall)
        patch.object(self.api, 'BUNDLE', self.bundle).start()
        patch.object(self.api, 'execute', self.execute).start()
        patch.object(self.api, 'time', SimpleNamespace(monotonic=lambda: self.now, sleep=self.sleep)).start()

    def sleep(self, seconds):
        self.sleeps.append(json.loads((self.state / 'bootstrap.json').read_bytes())['phase'])
        self.now += seconds
        if self.on_sleep:
            self.on_sleep(len(self.sleeps))

    def pod(self, labels=None, *, at=None, ready=True, change=None):
        at = at or self.pod_time
        pod = {'kind': 'Pod', 'metadata': {'name': 'pod', 'labels': {**(labels or {}), 'pod-template-hash': 'x'}},
               'status': {'conditions': [{'type': 'Ready', 'status': 'True' if ready else 'False', 'lastTransitionTime': at}],
                          'containerStatuses': [{'ready': ready, 'state': {'running': {'startedAt': at}}}]}}
        if change:
            change(pod)
        return pod

    def workload(self, argv):
        namespace = argv[argv.index('-n') + 1]
        if 'deployment' in argv:
            name = argv[argv.index('deployment') + 1]
            if (namespace, name) not in self.replicas:
                raise ValueError('command failed: kubectl')
            spec = {'selector': {'matchLabels': {'tier': 'x', 'app': name}, **self.selector_extra.get(name, {})}}
            if self.replicas[(namespace, name)] is not None:
                spec['replicas'] = self.replicas[(namespace, name)]
            want = self.replicas[(namespace, name)] or 1
            status = {'observedGeneration': 2, 'updatedReplicas': want, 'availableReplicas': want, 'readyReplicas': want, **self.status_overrides.get(name, {})}
            return json.dumps({'kind': 'Deployment', 'metadata': {'name': name, 'generation': 2}, 'spec': spec, 'status': status})
        selector = dict(term.split('=') for term in argv[argv.index('-l') + 1].split(','))
        name = selector['app']
        # Overrides apply to the first replica only; an omitted replica count defaults to one.
        pods = [self.pod(selector, **(self.pod_overrides.get(name, {}) if i == 0 else {})) for i in range(self.replicas[(namespace, name)] or 1)]
        return json.dumps({'kind': 'List', 'items': pods})

    def execute(self, argv, *, env=None, stdin=None, timeout=None, explain=False):
        self.calls.append((argv, env))
        if explain:
            self.explained.append(argv)
        if 'version' in argv and 'ctr' in argv and self.runtime_failures:
            self.runtime_failures -= 1
            raise ValueError('command failed: docker exited 1: ctr: failed to dial "/run/containerd/containerd.sock": connection refused')
        if 'import' in argv:
            with self.import_lock:
                if self.import_failures:
                    raise self.import_failures.pop(0)
        if (self.state / 'bootstrap.json').exists():
            self.journal_at.setdefault(argv[1] if argv[0] == 'docker' else argv[-1], json.loads((self.state / 'bootstrap.json').read_bytes())['phase'])
        if argv[:2] == ['docker', 'load']:
            self.journal_at.setdefault('load at', self.now)
        if self.fail_command and self.fail_command in argv:
            raise ValueError('injected phase failure')
        if self.fail_once and self.fail_once in argv:
            self.fail_once = None
            raise ValueError('injected one-time failure')
        if self.reuse_api_down and REUSE_READ in argv:
            raise ValueError('command failed: kubectl')
        if argv[:2] == ['docker', 'ps']:
            return self.node_id if self.has_node else ''
        if argv[:2] == ['docker', 'inspect']:
            return json.dumps([{'Id': self.node_id, 'Image': self.manifest['node']['configDigest'], 'Config': {'Labels': {'io.x-k8s.kind.cluster': 'bridge-' + self.installation.replace('-', '')}}, 'State': {'Running': self.running, 'StartedAt': self.node_started}}])
        if argv[:2] == ['docker', 'start']:
            self.running = True
            self.node_started = self.next_start or self.node_started
        if argv[0] == 'kmx' and 'up' in argv:
            self.has_node = True
            if self.create_then_fail:
                raise ValueError('partial create retained')
        if 'inspecti' in argv:
            reference = argv[-1]
            if reference in self.missing_images:
                raise ValueError('command failed: docker')
            row = next(r for r in self.manifest['images'] if reference == r['repository'] + '@' + r['manifestDigest'])
            return json.dumps({'status': {'id': row['configDigest'], 'repoDigests': [reference]}})
        if argv[0] == 'kubectl' and ('deployment' in argv or 'pods' in argv):
            return self.workload(argv)
        if argv[0] == 'kubectl' and 'nodes' in argv:
            return json.dumps({'kind': 'List', 'items': [{'kind': 'Node', 'status': {'conditions': [{'type': 'Ready', 'status': self.node_ready}]}}]})
        if argv[0] == 'kubectl' and 'pvc' in argv and 'get' in argv:
            return json.dumps({'kind': 'List', 'items': [{'kind': 'PersistentVolumeClaim', 'status': {'phase': phase}} for phase in self.claims]})
        if argv[0] == 'kubectl' and 'secrets' in argv:
            return self.releases
        if ORKA_READYZ in argv:
            if isinstance(self.orka_answer, Exception):
                raise self.orka_answer
            return self.orka_answer
        return ''

    def test_cluster_descriptor_is_created_once_and_backfills_a_legacy_kind_workspace(self):
        journal = self.api.bootstrap(self.lock, self.state)
        path = self.state / 'cluster.json'
        label = 'bridge-' + self.installation.replace('-', '')
        self.assertEqual(json.loads(path.read_bytes()), {
            'schemaVersion': 'bridge-cluster/v1', 'installationId': self.installation,
            'backend': 'kind', 'context': 'kind-' + label, 'kubeconfig': str(self.state / 'kubeconfig'),
            'runtimeSocket': '/var/run/docker.sock', 'nodeName': label + '-control-plane',
        })
        self.assertEqual(path.stat().st_mode & 0o7777, 0o600)
        self.assertEqual(path.stat().st_uid, os.geteuid())
        self.assertFalse(any('KMX_CLUSTER_DESCRIPTOR' in env for _, env in self.calls))
        inode = path.stat().st_ino
        self.api.resume(self.lock, self.state)
        self.assertEqual(inode, path.stat().st_ino)
        raw = path.read_bytes()
        path.unlink()
        self.calls.clear()
        self.assertEqual(journal, self.api.resume(self.lock, self.state))
        self.assertEqual(raw, path.read_bytes())
        self.assertFalse(any('install' in args or 'load' in args for args, _ in self.calls))

    def test_a_missing_descriptor_is_published_only_after_the_cluster_checks_pass(self):
        path = self.state / 'cluster.json'
        self.fail_command = 'up'
        with self.assertRaisesRegex(ValueError, 'injected phase failure'):
            self.api.bootstrap(self.lock, self.state)
        self.assertFalse(path.exists())
        self.fail_command = None
        (self.state / 'cluster-create.intent').unlink()
        self.api.bootstrap(self.lock, self.state)
        path.unlink()
        # A legacy workspace: neither the reuse path nor the full path gets past kmx's cluster step.
        self.fail_command = 'up'
        with self.assertRaisesRegex(ValueError, 'injected phase failure'):
            self.api.resume(self.lock, self.state)
        self.assertFalse(path.exists())
        self.fail_command = None
        published = []
        original = self.api.publish_cluster
        def publish(*args):
            published.append(any(argv[0] == 'kmx' and 'up' in argv for argv, _ in self.calls))
            original(*args)
        self.calls.clear()
        with patch.object(self.api, 'publish_cluster', publish):
            self.api.resume(self.lock, self.state)
            self.assertTrue(path.exists())
            path.unlink()
            self.calls.clear()
            self.api.resume(self.lock, self.state)
        self.assertEqual([True, True], published)
        path.unlink()
        # A node replaced during the cluster step is refused before the descriptor appears.
        original_execute = self.execute
        def replaced(argv, **kwargs):
            result = original_execute(argv, **kwargs)
            if argv[0] == 'kmx' and 'up' in argv:
                self.node_id = 'b' * 64
            return result
        with patch.object(self.api, 'execute', replaced), self.assertRaisesRegex(ValueError, 'node identity changed'):
            self.api.resume(self.lock, self.state)
        self.assertFalse(path.exists())

    def test_untrusted_cluster_descriptors_do_not_run_commands_or_replace_saved_state(self):
        self.api.bootstrap(self.lock, self.state)
        self.calls.clear()
        journal = (self.state / 'bootstrap.json').read_bytes()
        path = self.state / 'cluster.json'
        raw = path.read_bytes()
        data = json.loads(raw)
        bad = [b'{}', b' ' * 4096 + raw, raw.decode().encode('utf-16'),
               raw.replace(b'{', b'{"backend":"kind",', 1),
               encoded(self.api.cluster_descriptor(self.state, self.installation, 'k3s-host'))]
        for key in [*data, 'unknown']:
            bad.append(encoded({**data, key: 'other'}))
        for invalid in bad:
            path.write_bytes(invalid)
            with self.assertRaises(ValueError):
                self.api.resume(self.lock, self.state)
            self.assertEqual(path.read_bytes(), invalid)
        self.assertEqual([], self.calls)
        self.assertEqual(journal, (self.state / 'bootstrap.json').read_bytes())

    def test_descriptor_refuses_unsafe_storage(self):
        self.api.bootstrap(self.lock, self.state)
        self.calls.clear()
        path = self.state / 'cluster.json'
        path.chmod(0o640)
        with self.assertRaises(ValueError):
            self.api.resume(self.lock, self.state)
        path.chmod(0o600)
        other = self.state / 'other'
        os.link(path, other)
        with self.assertRaises(ValueError):
            self.api.resume(self.lock, self.state)
        path.unlink()
        path.symlink_to(other)
        with self.assertRaises(OSError):
            self.api.resume(self.lock, self.state)
        self.assertEqual([], self.calls)
        self.assertTrue(path.is_symlink())

    def test_k3s_target_is_installation_scoped_and_has_no_kind_environment(self):
        root = Path('/var/lib/bridge')
        target = self.api.cluster_descriptor(root, self.installation, 'k3s-host')
        label = 'bridge-' + self.installation.replace('-', '')
        self.assertEqual(target, {
            'schemaVersion': 'bridge-cluster/v1', 'installationId': self.installation,
            'backend': 'k3s-host', 'context': 'k3s-' + label, 'kubeconfig': '/var/lib/bridge/kubeconfig',
            'runtimeSocket': '/run/k3s/containerd/containerd.sock', 'nodeName': label,
        })
        env = self.api.environment(root, target)
        self.assertEqual(env['KUBECONFIG'], '/var/lib/bridge/kubeconfig')
        self.assertEqual(env['KMX_CLUSTER_DESCRIPTOR'], '/var/lib/bridge/cluster.json')
        self.assertFalse({'KIND_CLUSTER', 'DOCKER_HOST', 'CONTAINER_ENGINE', 'KIND_EXPERIMENTAL_PROVIDER'} & env.keys())
        with self.assertRaises(ValueError):
            self.api.cluster_descriptor(root, self.installation, 'unknown')

    def test_only_exact_offline_routes_and_no_provider_or_shadow_installer(self):
        result = self.api.bootstrap(self.lock, self.state)
        self.assertEqual('infrastructure-ready', result['phase'])
        commands = [args for args, _ in self.calls]
        kmx = [args for args in commands if args[0] == 'kmx']
        context = 'kind-bridge-' + self.installation.replace('-', '')
        self.assertEqual([
            ['kmx', '--context', context, 'cluster', 'up', '--step', 'cluster', '--offline-bundle', str(self.bundle)],
            ['kmx', '--context', context, 'cluster', 'orka', 'install', '--provider', '-', '--offline-bundle', str(self.bundle)],
        ], kmx)
        for args, env in self.calls:
            self.assertNotIn(args[0], ('helm', 'kind', 'ollama'))
            self.assertFalse(any(flag in args for flag in ('delete', '--force', '--force-conflicts', 'uninstall')))
            if args[0] == 'kmx':
                self.assertEqual(str(self.state / 'kubeconfig'), env['KUBECONFIG'])
                self.assertEqual('bridge-' + self.installation.replace('-', ''), env['KIND_CLUSTER'])
        self.assertEqual(self.node_id, result['nodeIds'][0])
        kube = ['kubectl', '--context', context, '--request-timeout=10s']
        self.assertIn([*kube, 'get', ORKA_READYZ], commands)
        # Each Deployment's own pods, never a namespace-wide listing.
        self.assertIn([*kube, '-n', 'orka-system', 'get', 'pods', '-l', 'app=orka-api-controller,tier=x', '-o', 'json'], commands)
        self.assertFalse(any('get' in args and 'pods' in args and '-l' not in args for args in commands))
        self.assertEqual([], self.sleeps)

    def restart(self, *, bootstrap=True, reuse=False):
        # The VM restarts: the stopped node's StartedAt changes only when it starts again,
        # status from the earlier run is stale and Orka's Service refuses.
        if bootstrap:
            self.api.bootstrap(self.lock, self.state)
        if not reuse:
            # These cases exercise the full path's serving wait: a failed release refuses reuse at once.
            self.releases = '1 failed\n'
        self.calls.clear()
        self.node_started = '2026-11-05T00:20:00.123456789Z'
        self.running, self.next_start = False, '2026-11-05T00:40:00.5Z'
        self.orka_answer = ValueError('command failed: kubectl')

    def test_restart_waits_until_orka_serves_on_status_since_node_start(self):
        self.restart()
        # Orka already answers: only pod status from before the node started holds the marker back.
        self.orka_answer = '{"status":"ok","checks":{"store":"ok","kubernetes":"ok"}}'
        reasons = []
        original = self.api.not_serving
        def observed(*args):
            reasons.append(original(*args))
            return reasons[-1]
        def kubelet(count):
            if count == 1:
                self.pod_time = '2026-11-05T00:40:20Z'
                self.orka_answer = ValueError('command failed: kubectl')
            if count == 3:
                self.orka_answer = '{"status":"ok","checks":{"store":"ok","kubernetes":"ok"}}'
        self.on_sleep = kubelet
        with patch.object(self.api, 'not_serving', observed):
            self.assertEqual('infrastructure-ready', self.api.resume(self.lock, self.state)['phase'])
        self.assertEqual(['orka-ready'] * 3, self.sleeps)
        self.assertEqual(['coredns not ready', 'Orka API: command failed: kubectl', 'Orka API: command failed: kubectl', None], reasons)
        self.assertIn(['docker', 'start', self.node_id], [args for args, _ in self.calls])

    def test_refusal_names_the_last_reason(self):
        self.restart()
        def kubelet(count):
            if count == 1:
                self.pod_time = '2026-11-05T00:40:20Z'
        self.on_sleep = kubelet
        with self.assertRaisesRegex(ValueError, 'not serving since node start: Orka API: command failed: kubectl$'):
            self.api.resume(self.lock, self.state)

    def test_restart_refuses_within_bound_unless_orka_serves_since_node_start(self):
        fresh, stale, ok = '2026-11-05T00:40:20Z', '2026-11-05T00:20:30Z', '{"status":"ok"}'
        def running(value):
            return lambda pod: pod['status']['containerStatuses'][0]['state'].update(running=value)
        cases = {
            'stale status with an answer': ({}, ok, stale, 'coredns not ready'),
            'Orka Service refused': ({}, ValueError('command failed: kubectl'), fresh, 'Orka API: command failed: kubectl'),
            'Orka Service read timed out': ({}, subprocess.TimeoutExpired(['kubectl'], 30), fresh, 'Orka API: TimeoutExpired'),
            'another server answered': ({}, 'ok\n', fresh, 'Orka API: JSONDecodeError'),
            'Orka not ready': ({}, '{"status":"not ready","checks":{"store":"unhealthy"}}', fresh, 'Orka API not ready'),
            'duplicate status keys': ({}, '{"status":"not ready","status":"ok"}', fresh, 'Orka API: duplicate JSON key'),
            'deeply nested answer': ({}, '[' * 100000 + ']' * 100000, fresh, 'Orka API: JSON nesting exceeds decoder limit'),
            'publisher status stale': ({'orka-api-workspace-publisher': {'at': stale}}, ok, fresh, 'orka-api-workspace-publisher not ready'),
            'SCM egress proxy status stale': ({'orka-api-scm-egress-proxy': {'at': stale}}, ok, fresh, 'orka-api-scm-egress-proxy not ready'),
            'one CoreDNS replica not ready': ({'coredns': {'ready': False}}, ok, fresh, 'coredns not ready'),
            'controller ready in the node start second': ({'orka-api-controller': {'at': '2026-11-05T00:40:00Z'}}, ok, fresh, 'orka-api-controller not ready'),
            'malformed start time': ({'orka-api-controller': {'change': running({'startedAt': 'yesterday'})}}, ok, fresh, 'orka-api-controller: invalid timestamp'),
            'out-of-range start time': ({'orka-api-controller': {'change': running({'startedAt': '2026-13-05T00:40:20Z'})}}, ok, fresh, 'orka-api-controller: invalid timestamp'),
            'unexpected status shape': ({'orka-api-controller': {'change': running(None)}}, ok, fresh, 'orka-api-controller: AttributeError'),
        }
        self.api.bootstrap(self.lock, self.state)
        for name, (overrides, answer, pod_time, reason) in cases.items():
            with self.subTest(name):
                self.restart(bootstrap=False)
                self.now, self.sleeps[:] = 0.0, []
                self.pod_overrides, self.orka_answer, self.pod_time = overrides, answer, pod_time
                with self.assertRaisesRegex(ValueError, 'not serving since node start: ' + re.escape(reason) + '$'):
                    self.api.resume(self.lock, self.state)
                self.assertGreaterEqual(self.now, self.api.SERVING_SECONDS)
                self.assertLessEqual(self.now, self.api.SERVING_SECONDS + 2)
                self.assertEqual({'orka-ready'}, set(self.sleeps))
                self.assertEqual('orka-ready', json.loads((self.state / 'bootstrap.json').read_bytes())['phase'])

    def test_missing_or_unsupported_workload_is_not_serving(self):
        self.restart()
        self.pod_time, self.orka_answer = '2026-11-05T00:40:20Z', '{"status":"ok"}'
        self.selector_extra['orka-api-controller'] = {'matchExpressions': [{'key': 'app', 'operator': 'Exists'}]}
        with self.assertRaisesRegex(ValueError, 'not serving since node start: orka-api-controller: unsupported workload selector$'):
            self.api.resume(self.lock, self.state)
        self.selector_extra.clear()
        del self.replicas[('orka-system', 'orka-api-workspace-publisher')]
        self.now = 0.0
        with self.assertRaisesRegex(ValueError, 'not serving since node start: orka-api-workspace-publisher: command failed: kubectl$'):
            self.api.resume(self.lock, self.state)
        self.assertEqual('orka-ready', json.loads((self.state / 'bootstrap.json').read_bytes())['phase'])

    def test_omitted_replica_count_needs_one_ready_pod(self):
        self.replicas[('kube-system', 'coredns')] = None
        self.assertEqual('infrastructure-ready', self.api.bootstrap(self.lock, self.state)['phase'])
        self.assertEqual([], self.sleeps)
        self.pod_overrides = {'coredns': {'ready': False}}
        with self.assertRaisesRegex(ValueError, 'not serving since node start: coredns not ready$'):
            self.api.resume(self.lock, self.state)

    def test_ready_counts_only_status_reported_after_the_node_start_second(self):
        since = self.api.seconds('2026-11-05T00:40:00.5Z')
        fresh = '2026-11-05T00:40:01Z'
        def variant(change):
            pod = self.pod(at=fresh)
            change(pod)
            return pod
        self.assertTrue(self.api.ready_since(self.pod(at=fresh), since))
        for name, pod in {
            'stale': self.pod(at='2026-11-05T00:20:30Z'),
            'same second as node start': self.pod(at='2026-11-05T00:40:00Z'),
            'not ready': self.pod(at=fresh, ready=False),
            'stale condition': variant(lambda p: p['status']['conditions'][0].update(lastTransitionTime='2026-11-05T00:20:30Z')),
            'container started before node': variant(lambda p: p['status']['containerStatuses'][0]['state']['running'].update(startedAt='2026-11-05T00:20:30Z')),
            'container waiting': variant(lambda p: p['status']['containerStatuses'][0].update(state={'waiting': {'reason': 'CrashLoopBackOff'}})),
            'container not ready': variant(lambda p: p['status']['containerStatuses'][0].update(ready=False)),
            'second container stale': variant(lambda p: p['status']['containerStatuses'].append({'ready': True, 'state': {'running': {'startedAt': '2026-11-05T00:20:30Z'}}})),
            'no containers': variant(lambda p: p['status'].update(containerStatuses=[])),
            'terminating': variant(lambda p: p['metadata'].update(deletionTimestamp=fresh)),
            'no status': variant(lambda p: p.pop('status')),
        }.items():
            with self.subTest(name):
                self.assertFalse(self.api.ready_since(pod, since))
        for value in ('2026-11-05 00:40:01Z', '2026-11-05T00:40:01+00:00', None):
            with self.subTest(value), self.assertRaises(ValueError):
                self.api.seconds(value)

    def test_resume_starts_only_exact_journaled_ids(self):
        self.api.bootstrap(self.lock, self.state)
        self.calls.clear()
        self.running = False
        self.api.resume(self.lock, self.state)
        self.assertIn(['docker', 'start', self.node_id], [args for args, _ in self.calls])
        self.node_id = 'b' * 64
        self.calls.clear()
        with self.assertRaisesRegex(ValueError, 'node identity'):
            self.api.resume(self.lock, self.state)
        self.assertFalse(any('start' in a or a[0] == 'kmx' for a, _ in self.calls))

    def test_missing_owned_node_cannot_recreate_cluster(self):
        self.api.bootstrap(self.lock, self.state)
        self.has_node = False
        self.calls.clear()
        with self.assertRaisesRegex(ValueError, 'node identity'):
            self.api.resume(self.lock, self.state)
        self.assertFalse(any(a[0] == 'kmx' for a, _ in self.calls))

    def test_failed_install_keeps_cache_phase_and_propagates_refusal(self):
        self.fail_command = 'install'
        with self.assertRaisesRegex(ValueError, 'injected'):
            self.api.bootstrap(self.lock, self.state)
        journal = json.loads((self.state / 'bootstrap.json').read_bytes())
        self.assertEqual('cache-verified', journal['phase'])
        self.assertEqual([self.node_id], journal['nodeIds'])
        self.calls.clear()
        with self.assertRaises(ValueError):
            self.api.resume(self.lock, self.state)
        self.assertFalse(any('delete' in a or '--force' in a for a, _ in self.calls))

    def test_failed_creation_without_visible_nodes_is_not_replayed(self):
        self.fail_command = 'up'
        with self.assertRaises(ValueError):
            self.api.bootstrap(self.lock, self.state)
        self.fail_command = None
        self.calls.clear()
        with self.assertRaisesRegex(ValueError, 'uncertain'):
            self.api.bootstrap(self.lock, self.state)
        self.assertFalse(any(args[0] == 'kmx' for args, _ in self.calls))

    def test_partial_create_is_retained_not_adopted_on_retry(self):
        self.create_then_fail = True
        with self.assertRaises(ValueError):
            self.api.bootstrap(self.lock, self.state)
        self.create_then_fail = False
        self.calls.clear()
        with self.assertRaisesRegex(ValueError, 'unjournaled'):
            self.api.bootstrap(self.lock, self.state)
        self.assertFalse(any(a[0] == 'kmx' for a, _ in self.calls))

    def test_corrupt_or_other_input_journal_blocks_before_commands(self):
        self.api.bootstrap(self.lock, self.state)
        self.calls.clear()
        (self.state / 'bootstrap.json').write_text('{}')
        with self.assertRaises(ValueError):
            self.api.bootstrap(self.lock, self.state)
        self.assertEqual([], self.calls)

    def test_concurrent_bootstrap_is_refused_without_commands(self):
        with self.api.operation_lock(self.state), self.assertRaisesRegex(ValueError, 'busy'):
            self.api.bootstrap(self.lock, self.state)
        self.assertEqual([], self.calls)

    def test_cli_retains_guard_reason_but_not_raw_system_errors(self):
        import io
        import subprocess
        for error, visible in ((ValueError('uncertain cluster creation retained; manual recovery required'), 'uncertain cluster creation'), (OSError('secret-system-detail'), 'OSError'), (subprocess.CalledProcessError(2, ['secret-command']), 'CalledProcessError')):
            stream = io.StringIO()
            with patch('sys.argv', ['lifecycle', 'bootstrap', '--lock', 'unused']), patch.object(self.api, 'load_lock', return_value=self.lock), patch.object(self.api, 'bootstrap', side_effect=error), patch('sys.stderr', stream):
                self.assertEqual(2, self.api.main())
            self.assertIn(visible, stream.getvalue())
            self.assertNotIn('secret-', stream.getvalue())

    def test_full_path_hashes_each_shipped_archive_once(self):
        with patch.object(self.api, 'checked_file', wraps=self.api.checked_file) as checked:
            self.assertEqual('infrastructure-ready', self.api.bootstrap(self.lock, self.state)['phase'])
        hashed = [call.args[1] for call in checked.call_args_list if call.args[1].endswith('.tar')]
        archives = ['node.docker.tar'] + ['components/' + r['component'] + '.oci.tar' for r in self.manifest['images']]
        self.assertEqual(sorted(archives), sorted(hashed))
        self.assertFalse((self.bundle / 'components/kind-node.oci.tar').exists())
        self.assertIn(['docker', 'load', '--input', str(self.bundle / 'node.docker.tar')], [args for args, _ in self.calls])

    def test_altered_node_archive_blocks_before_commands(self):
        (self.bundle / 'node.docker.tar').write_bytes(b'wrong')
        with self.assertRaises(ValueError):
            self.api.bootstrap(self.lock, self.state)
        self.assertEqual([], self.calls)

    def test_altered_archive_blocks_before_commands(self):
        (self.bundle / 'components/controller.oci.tar').write_bytes(b'wrong')
        with self.assertRaises(ValueError):
            self.api.bootstrap(self.lock, self.state)
        self.assertEqual([], self.calls)


    # Reuse of the cluster the last full run left ready.

    def full_path_ran(self):
        commands = [args for args, _ in self.calls]
        return (['docker', 'load', '--input', str(self.bundle / 'node.docker.tar')] in commands
                and any('inspecti' in a for a in commands) and any(a[0] == 'kmx' and 'install' in a for a in commands))

    def journal(self):
        return json.loads((self.state / 'bootstrap.json').read_bytes())

    def test_reuse_skips_archives_node_load_imports_and_orka_install(self):
        self.api.bootstrap(self.lock, self.state)
        recorded = (self.state / 'bootstrap.json').read_bytes()
        self.restart(bootstrap=False, reuse=True)
        self.orka_answer = '{"status":"ok"}'
        self.pod_time = '2026-11-05T00:40:20Z'
        with patch.object(self.api, 'checked_file', wraps=self.api.checked_file) as checked:
            self.assertEqual('infrastructure-ready', self.api.resume(self.lock, self.state)['phase'])
        commands = [args for args, _ in self.calls]
        context = 'kind-bridge-' + self.installation.replace('-', '')
        kube = ['kubectl', '--context', context, REUSE_READ]
        self.assertIn(['docker', 'start', self.node_id], commands)
        self.assertIn(['kmx', '--context', context, 'cluster', 'up', '--step', 'cluster', '--offline-bundle', str(self.bundle)], commands)
        for read in (['get', '--raw=/readyz'], ['get', 'nodes', '-o', 'json'], ['-n', 'orka-system', 'get', 'pvc', '-o', 'json'], ['get', ORKA_READYZ]):
            self.assertIn([*kube, *read], commands)
        self.assertFalse(any(a[:2] == ['docker', 'load'] or 'import' in a or 'install' in a for a in commands))
        # Every exact image is still looked up in the node's CRI, without importing.
        self.assertEqual(sorted(r['repository'] + '@' + r['manifestDigest'] for r in self.manifest['images']),
                         sorted(a[-1] for a in commands if 'inspecti' in a))
        # The large archives are not read; the identity and executables are.
        hashed = {call.args[1] for call in checked.call_args_list}
        self.assertNotIn('node.docker.tar', hashed)
        self.assertFalse(any(c['archive'] in hashed for c in self.lock['components']))
        self.assertTrue({t['path'] for t in self.lock['tools'] if t['name'] in ('kmx', 'kubectl', 'kmx-offline-manifest')} <= hashed)
        # The record is not rewritten by a reuse, and reuse waits nothing when already serving.
        self.assertEqual(recorded, (self.state / 'bootstrap.json').read_bytes())
        self.assertEqual([], self.sleeps)

    def test_reuse_waits_for_the_cluster_to_serve_since_node_start(self):
        self.restart(reuse=True)
        def kubelet(count):
            if count == 2:
                self.pod_time = '2026-11-05T00:40:20Z'
                self.orka_answer = '{"status":"ok"}'
        self.on_sleep = kubelet
        self.assertEqual('infrastructure-ready', self.api.resume(self.lock, self.state)['phase'])
        self.assertEqual(['infrastructure-ready'] * 2, self.sleeps)
        self.assertFalse(self.full_path_ran())

    def test_journal_short_of_infrastructure_ready_takes_the_full_path(self):
        self.api.bootstrap(self.lock, self.state)
        for phase in ('cluster-ready', 'cache-verified', 'orka-ready'):
            with self.subTest(phase):
                self.api.save(self.state, {**self.journal(), 'phase': phase})
                self.calls.clear()
                self.assertEqual('infrastructure-ready', self.api.resume(self.lock, self.state)['phase'])
                self.assertTrue(self.full_path_ran())
                self.assertFalse(any(REUSE_READ in a for a, _ in self.calls))

    def test_other_or_unreadable_journal_identity_refuses_without_reuse(self):
        self.api.bootstrap(self.lock, self.state)
        good = self.journal()
        for name, value in {'other inputs, as after an upgrade': encoded({**good, 'inputIdentity': 'f' * 64}),
                            'other installation': encoded({**good, 'installationId': str(uuid.uuid4())}),
                            'unknown phase': encoded({**good, 'phase': 'ready'}),
                            'no node identity': encoded({**good, 'nodeIds': []}),
                            'unreadable': b'{"phase": "infrastructure-ready"'}.items():
            with self.subTest(name):
                (self.state / 'bootstrap.json').write_bytes(value)
                self.calls.clear()
                with self.assertRaises(ValueError):
                    self.api.resume(self.lock, self.state)
                self.assertEqual([], self.calls)

    def test_fresh_workspace_without_journal_takes_the_full_path(self):
        self.assertEqual('infrastructure-ready', self.api.bootstrap(self.lock, self.state)['phase'])
        self.assertTrue(self.full_path_ran())
        self.assertFalse(any(REUSE_READ in a for a, _ in self.calls))

    def doubt(self, change, *, bounded=True):
        """Reuse refuses for one reason; the full path then runs and reaches infrastructure-ready."""
        self.api.bootstrap(self.lock, self.state)
        self.calls.clear()
        self.journal_at.clear()
        self.now = 0.0
        change()
        self.assertEqual('infrastructure-ready', self.api.resume(self.lock, self.state)['phase'])
        self.assertTrue(self.full_path_ran())
        # The claim was withdrawn before the full path's first step.
        self.assertEqual('cluster-ready', self.journal_at['load'])
        # Reuse gives up within its bound, or at once when waiting cannot change the answer.
        reused = [phase for phase in self.sleeps if phase == 'infrastructure-ready']
        self.assertEqual(reused, self.sleeps[:len(reused)])
        if bounded:
            self.assertGreaterEqual(self.journal_at['load at'], self.api.REUSE_SECONDS)
            self.assertLessEqual(self.journal_at['load at'], self.api.REUSE_SECONDS + 2)
        else:
            self.assertEqual(0.0, self.journal_at['load at'])
            self.assertEqual([], reused)

    def test_kmx_cluster_refusal_falls_back(self):
        self.doubt(lambda: setattr(self, 'fail_once', 'up'), bounded=False)

    def test_api_not_answering_within_bound_falls_back(self):
        self.doubt(lambda: setattr(self, 'reuse_api_down', True))

    def test_node_not_ready_falls_back(self):
        def change():
            self.node_ready = 'Unknown'
            self.on_sleep = lambda _: setattr(self, 'node_ready', 'True' if self.journal()['phase'] != 'infrastructure-ready' else 'Unknown')
        self.doubt(change)

    def test_unbound_or_missing_orka_volumes_fall_back(self):
        for claims in (['Pending'], ['Bound', 'Lost'], []):
            with self.subTest(claims):
                self.setUp()
                self.doubt(lambda: setattr(self, 'claims', claims))

    def test_release_not_deployed_falls_back_at_once(self):
        for listing in ('1 failed\n', '1 deployed\n2 pending-upgrade\n', '2 superseded\n', '', 'x deployed\n', '1 deployed extra\n'):
            with self.subTest(listing):
                self.setUp()
                self.doubt(lambda: setattr(self, 'releases', listing), bounded=False)

    def test_deployment_not_rolled_out_falls_back(self):
        for status in ({'observedGeneration': 1}, {'availableReplicas': 0}, {'updatedReplicas': 0}, {'unavailableReplicas': 1}):
            with self.subTest(status):
                self.setUp()
                self.doubt(lambda: self.status_overrides.update({'orka-api-controller': status}))

    def test_stale_pods_fall_back_and_full_path_then_serves(self):
        def change():
            self.running, self.next_start = False, '2026-11-05T00:40:00.5Z'
            # The pods report ready only once the full path is under way.
            self.on_sleep = lambda _: setattr(self, 'pod_time', '2026-11-05T00:40:20Z' if self.journal()['phase'] != 'infrastructure-ready' else self.pod_time)
            self.status_overrides = {}
        self.doubt(change)

    def imports(self):
        return [a for a, _ in self.calls if 'import' in a]

    def test_imports_overlap_but_install_waits_for_every_exact_image(self):
        barrier = Barrier(3, timeout=5)
        lock = Lock()
        entered, verified = [], []
        def execute(argv, **kwargs):
            if 'import' in argv:
                with lock:
                    entered.append(kwargs['stdin'])
                    first = len(entered) <= 3
                if first:
                    barrier.wait()
            if 'install' in argv:
                self.assertEqual(len(self.manifest['images']), len(verified))
                self.assertEqual('cache-verified', self.journal()['phase'])
            result = self.execute(argv, **kwargs)
            if 'inspecti' in argv:
                with lock:
                    verified.append(argv[-1])
            return result
        with patch.object(self.api, 'execute', execute):
            self.assertEqual('infrastructure-ready', self.api.bootstrap(self.lock, self.state)['phase'])
        self.assertCountEqual(verified, [row['repository'] + '@' + row['manifestDigest'] for row in self.manifest['images']])

    def test_failed_image_job_waits_for_the_other_running_job(self):
        barrier = Barrier(2, timeout=5)
        finished = Event()
        def work(name):
            barrier.wait()
            if name == 'first':
                raise ValueError('image refused')
            finished.set()
        with self.assertRaisesRegex(ValueError, 'image refused'):
            self.api.run_image_jobs(['first', 'second'], work)
        self.assertTrue(finished.is_set())

    def test_a_failed_image_job_starts_no_queued_job(self):
        barrier = Barrier(3, timeout=5)
        release = Event()
        started = []
        def work(name):
            started.append(name)
            barrier.wait()
            if name == 'first':
                raise ValueError('image refused')
            release.wait(5)
        Timer(0.5, release.set).start()
        with self.assertRaisesRegex(ValueError, 'image refused'):
            self.api.run_image_jobs(['first', 'second', 'third', 'fourth'], work)
        self.assertCountEqual(['first', 'second', 'third'], started)

    def test_the_full_path_waits_for_the_node_runtime_before_importing(self):
        self.runtime_failures = 4
        self.assertEqual('infrastructure-ready', self.api.bootstrap(self.lock, self.state)['phase'])
        # One-second polls while containerd starts, all at cluster-ready, then every image imported once.
        self.assertEqual(['cluster-ready'] * 4, self.sleeps)
        self.assertEqual(len(self.manifest['images']), len(self.imports()))
        probes = [a for a, _ in self.calls if 'version' in a or 'info' in a]
        self.assertIn(['docker', 'exec', self.node_id, 'ctr', '--namespace', 'k8s.io', 'version'], probes)
        self.assertIn(['docker', 'exec', self.node_id, 'crictl', 'info'], probes)
        # Only the node's image tools explain a failure; nothing else's output reaches the journal.
        self.assertEqual(sorted(map(tuple, probes + self.imports() + [a for a, _ in self.calls if 'inspecti' in a])), sorted(map(tuple, self.explained)))

    def test_a_failed_import_is_tried_again_and_then_serves(self):
        for error in (ValueError('command failed: docker exited 1: ctr: unexpected EOF'), subprocess.TimeoutExpired('docker', 600), OSError('gone')):
            with self.subTest(type(error).__name__):
                self.setUp()
                self.import_failures = [error]
                with patch('sys.stderr') as stderr:
                    self.assertEqual('infrastructure-ready', self.api.bootstrap(self.lock, self.state)['phase'])
                self.assertEqual(len(self.manifest['images']) + 1, len(self.imports()))
                self.assertEqual(['cluster-ready'], self.sleeps)
                self.assertEqual(3, self.now)
                said = ''.join(c.args[0] for c in stderr.write.call_args_list)
                self.assertIn('guest infrastructure: importing ', said)
                self.assertIn(' again: ', said)

    def test_an_image_that_never_imports_is_refused_with_the_nodes_reason(self):
        reason = 'command failed: docker exited 1: ctr: content digest sha256:abc: not found'
        attempts = []
        def fail_one(argv, **kwargs):
            if 'import' in argv and kwargs['stdin'].name == 'controller.oci.tar':
                attempts.append(argv)
                raise ValueError(reason)
            return self.execute(argv, **kwargs)
        patch.object(self.api, 'execute', fail_one).start()
        with patch('sys.stderr'), self.assertRaisesRegex(ValueError, r'^importing \S+ failed 3 times: ' + re.escape(reason) + '$'):
            self.api.bootstrap(self.lock, self.state)
        self.assertEqual(3, len(attempts))
        self.assertFalse(any("install" in args for args, _ in self.calls))
        # Two pauses, each longer than the last, and the claim stays withdrawn for Try again.
        self.assertEqual(3 + 6, self.now)
        self.assertEqual('cluster-ready', self.journal()['phase'])

    def test_a_runtime_that_never_answers_is_bounded_and_named(self):
        self.runtime_failures = 10 ** 6
        with self.assertRaisesRegex(ValueError, '^node runtime not answering: .*containerd.sock'):
            self.api.bootstrap(self.lock, self.state)
        self.assertEqual([], self.imports())
        self.assertEqual(self.api.RUNTIME_SECONDS, self.now)
        self.assertEqual('cluster-ready', self.journal()['phase'])

    def test_a_runtime_lost_after_a_failed_import_is_waited_for_again(self):
        injected = False
        def lost(argv, **kwargs):
            nonlocal injected
            if 'import' in argv and kwargs['stdin'].name == 'controller.oci.tar' and not injected:
                injected = True
                self.runtime_failures = 2
                self.calls.append((argv, None))
                raise ValueError('command failed: docker exited 1: ctr: connection reset')
            return self.execute(argv, **kwargs)
        patch.object(self.api, 'execute', lost).start()
        with patch('sys.stderr'):
            self.assertEqual('infrastructure-ready', self.api.bootstrap(self.lock, self.state)['phase'])
        # The pause after the failure, then two polls until containerd answers again.
        self.assertEqual(3 + 2, self.now)
        self.assertEqual(len(self.manifest['images']) + 1, len(self.imports()))

    def test_a_retried_import_still_proves_the_exact_image(self):
        row = next(r for r in self.manifest['images'] if r['component'] == 'ai-worker')
        self.missing_images.add(row['repository'] + '@' + row['manifestDigest'])
        with patch('sys.stderr'), self.assertRaisesRegex(ValueError, 'importing ai-worker failed 3 times: command failed: docker'):
            self.api.bootstrap(self.lock, self.state)

    def test_only_kmx_and_explained_image_commands_carry_child_output(self):
        patch.stopall()
        script = ['sh', '-c', 'printf "\\033[31mno such image\\033[0m\\nsecond line\\n" >&2; exit 3']
        with self.assertRaisesRegex(ValueError, r'^command failed: sh exited 3: no such image \| second line$'):
            self.api.execute(script, explain=True)
        with self.assertRaisesRegex(ValueError, r'^command failed: sh$'):
            self.api.execute(script)

    def test_image_missing_from_the_node_falls_back_at_once_and_is_imported_again(self):
        row = next(r for r in self.manifest['images'] if r['component'] == 'ai-worker')
        reference = row['repository'] + '@' + row['manifestDigest']
        original = self.execute
        def imported(argv, **kwargs):
            if 'import' in argv:
                self.missing_images.discard(reference)
            return original(argv, **kwargs)
        def change():
            self.missing_images.add(reference)
            patch.object(self.api, 'execute', imported).start()
        self.doubt(change, bounded=False)

    def test_unexpected_error_during_reuse_falls_back(self):
        original = self.execute
        def missing(argv, **kwargs):
            if REUSE_READ in argv:
                raise FileNotFoundError('kubectl')
            return original(argv, **kwargs)
        def change():
            patch.object(self.api, 'execute', missing).start()
        self.doubt(change, bounded=False)

    def test_failed_full_path_after_reuse_does_not_restore_the_record(self):
        self.api.bootstrap(self.lock, self.state)
        self.releases, self.fail_command = '1 failed\n', 'install'
        with self.assertRaisesRegex(ValueError, 'injected'):
            self.api.resume(self.lock, self.state)
        self.assertEqual('cache-verified', self.journal()['phase'])
        # Healthy again, but only a full run that succeeds can vouch for it.
        self.releases, self.fail_command = '1 deployed\n', None
        self.calls.clear()
        self.assertEqual('infrastructure-ready', self.api.resume(self.lock, self.state)['phase'])
        self.assertTrue(self.full_path_ran())
        self.assertFalse(any(REUSE_READ in a for a, _ in self.calls))

    def test_reuse_does_not_read_archives_but_the_full_path_after_it_does(self):
        self.api.bootstrap(self.lock, self.state)
        (self.bundle / 'components/controller.oci.tar').write_bytes(b'wrong')
        # The archive is not used by a reuse, so it is not read.
        self.assertEqual('infrastructure-ready', self.api.resume(self.lock, self.state)['phase'])
        self.calls.clear()
        self.releases = '1 failed\n'
        with self.assertRaises(ValueError):
            self.api.resume(self.lock, self.state)
        self.assertEqual('cluster-ready', self.journal()['phase'])
        self.assertFalse(any(a[:2] == ['docker', 'load'] for a, _ in self.calls))

    def test_reused_kmx_or_kubectl_must_still_match_the_lock(self):
        self.api.bootstrap(self.lock, self.state)
        for name in ('kmx', 'kubectl'):
            with self.subTest(name):
                path = self.bundle / next(t['path'] for t in self.lock['tools'] if t['name'] == name)
                original = path.read_bytes()
                path.write_bytes(b'other')
                self.calls.clear()
                with self.assertRaises(ValueError):
                    self.api.resume(self.lock, self.state)
                self.assertEqual([], self.calls)
                path.write_bytes(original)


class ExecuteTests(unittest.TestCase):
    def setUp(self):
        self.api = importlib.import_module('guest.lifecycle')
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.bin = Path(self.temp.name)

    def tool(self, name, script):
        path = self.bin / name
        path.write_text('#!/bin/sh\n' + script)
        path.chmod(0o700)
        return str(path)

    def test_kmx_refusal_keeps_its_closing_lines_without_escapes_or_box(self):
        kmx = self.tool('kmx', "printf '\\033[33m\\342\\225\\255\\342\\224\\200\\033[m\\r\\n\\033[33m\\342\\224\\202\\033[m   context  kind-secret-box \\033[33m\\342\\224\\202\\033[m\\r\\n"
                                 "\\033[33m\\342\\225\\260\\342\\224\\200\\033[m\\r\\nstarted\\nPHASE  [1/1] Install\\n\\noffline live workload set differs; refusing reinstall\\a\\n' >&2; exit 1\n")
        with self.assertRaises(ValueError) as raised:
            self.api.execute([kmx, 'cluster', 'orka', 'install'])
        self.assertEqual('command failed: kmx: started | PHASE  [1/1] Install | offline live workload set differs; refusing reinstall', str(raised.exception))

    def test_kmx_refusal_keeps_early_cause_before_long_stack_footer(self):
        kmx = self.tool('kmx', "printf 'PHASE Prepare kind cluster\\nERROR: synthetic early cause\\n' >&2; "
                                 "i=0; while [ \"$i\" -lt 100 ]; do printf 'synthetic stack frame %s\\n' \"$i\" >&2; i=$((i+1)); done; "
                                 "printf 'runtime/asm_arm64.s:1268\\nFAILED Prepare kind cluster\\nkind create: exit status 1\\n' >&2; exit 1\n")
        with self.assertRaises(ValueError) as raised:
            self.api.execute([kmx, 'cluster', 'up'])
        message = str(raised.exception)
        self.assertIn('ERROR: synthetic early cause', message)
        self.assertIn(' | ... | ', message)
        self.assertTrue(message.endswith('kind create: exit status 1'))
        self.assertNotIn('synthetic stack frame 70', message)

    def test_kmx_short_multiline_refusal_keeps_leading_context_once(self):
        kmx = self.tool('kmx', "printf 'early context\\nsecond context\\nthird context\\nfinal reason\\n' >&2; exit 1\n")
        with self.assertRaises(ValueError) as raised:
            self.api.execute([kmx])
        self.assertEqual('command failed: kmx: early context | second context | third context | final reason', str(raised.exception))

    def test_kmx_refusal_is_bounded(self):
        kmx = self.tool('kmx', "yes x | head -c 100000 | tr -d '\\n' >&2; echo >&2; echo final reason >&2; exit 1\n")
        with self.assertRaises(ValueError) as raised:
            self.api.execute([kmx])
        message = str(raised.exception)
        self.assertTrue(message.startswith('command failed: kmx: '))
        self.assertTrue(message.endswith(' | final reason'))
        self.assertIn(' | ... | ', message)
        self.assertLessEqual(len(message), len('command failed: kmx: ') + 8192)

    def test_other_commands_keep_only_fixed_text(self):
        kubectl = self.tool('kubectl', "echo secret-child-detail >&2; exit 1\n")
        with self.assertRaises(ValueError) as raised:
            self.api.execute([kubectl, 'get', 'nodes'])
        self.assertEqual('command failed: kubectl', str(raised.exception))

    def test_silent_kmx_failure_keeps_fixed_text(self):
        kmx = self.tool('kmx', "exit 3\n")
        with self.assertRaises(ValueError) as raised:
            self.api.execute([kmx])
        self.assertEqual('command failed: kmx', str(raised.exception))
