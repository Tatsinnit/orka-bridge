from pathlib import Path
from threading import Barrier
from unittest.mock import patch
import json
import unittest

from guest import k3s_host, lifecycle
from guest.tests import test_k3s_lifecycle, test_prebound


class StartupTests(unittest.TestCase):
    def pending_storage(self):
        guest = test_k3s_lifecycle.K3sLifecycleTests()
        self.addCleanup(guest.doCleanups)
        h = guest.setup_guest('amd64')
        h.state = h.state.resolve()
        self.enterContext(patch.object(k3s_host, 'PREBOUND_PROFILE', h.manifest['profile']))
        storage = test_prebound.PreboundTests()
        self.addCleanup(storage.doCleanups)
        storage.setup_storage(h.state, h.installation)
        original = lifecycle.execute

        def execute(argv, **kwargs):
            if 'create' in argv or ('get' in argv and ('pv' in argv or 'pvc' in argv) and '--request-timeout=10s' in argv):
                return storage.execute(argv, **kwargs)
            if 'install' in argv and not storage.claims:
                storage.attach_claims()
            return original(argv, **kwargs)

        def interrupt(argv, **kwargs):
            result = execute(argv, **kwargs)
            if 'import' in argv:
                raise RuntimeError('import interrupted')
            return result

        self.enterContext(patch.object(lifecycle, 'execute', execute))
        with patch.object(lifecycle, 'execute', interrupt), self.assertRaisesRegex(RuntimeError, 'import interrupted'):
            lifecycle.bootstrap(h.lock, h.state)
        self.assertEqual(h.journal()['phase'], 'cluster-ready')
        self.assertFalse(storage.parent.exists())
        self.assertFalse(storage.volumes)
        self.assertTrue((h.state / 'cluster-create.intent').is_file())
        h.calls.clear()
        return h, storage

    def test_prebound_interruption_resumes_same_node_before_creating_storage(self):
        h, storage = self.pending_storage()
        intent = h.state / 'cluster-create.intent'
        proof = intent.read_bytes()
        ready = lifecycle.resume(h.lock, h.state)
        self.assertEqual(ready['phase'], 'infrastructure-ready')
        self.assertEqual(ready['nodeIds'], [h.node_id])
        self.assertFalse((h.state / 'cluster-create.intent').exists())
        self.assertEqual(sum('install' in argv for argv, _ in h.calls), 1)
        self.assertEqual(sum('import' in argv for argv, _ in h.calls), 7)
        self.assertEqual(sum('inspecti' in argv for argv, _ in h.calls), 14)
        self.assertTrue(any('bridge-node' in argv for argv, _ in h.calls))
        storage.verify()
        self.assertEqual(lifecycle.resume(h.lock, h.state), ready)
        self.assertEqual(storage.chown.call_count, 2)
        intent.write_bytes(proof)
        with self.assertRaisesRegex(ValueError, 'pending storage identity'):
            lifecycle.resume(h.lock, h.state)
        storage.verify()

    def test_an_interrupted_install_resumes_with_the_volumes_it_created(self):
        def stop_install(argv):
            return 'install' in argv

        def stop_after_install(argv):
            return 'rollout' in argv
        for stop, keep_intent in ((stop_install, False), (stop_install, True), (stop_after_install, False)):
            with self.subTest(stop=stop.__name__, keep_intent=keep_intent):
                h, storage = self.pending_storage()
                intent = h.state / 'cluster-create.intent'
                proof = intent.read_bytes()
                execute = lifecycle.execute

                def interrupt(argv, stop=stop, execute=execute, **kwargs):
                    if stop(argv):
                        if stop is stop_after_install:
                            self.assertTrue(storage.claims)
                        raise RuntimeError('power lost')
                    return execute(argv, **kwargs)
                with patch.object(lifecycle, 'execute', interrupt), self.assertRaisesRegex(RuntimeError, 'power lost'):
                    lifecycle.resume(h.lock, h.state)
                self.assertFalse(intent.exists())
                if keep_intent:
                    # Power can also be lost between recording the volumes and removing the intent.
                    intent.write_bytes(proof)
                created = {name: volume['metadata']['uid'] for name, volume in storage.volumes.items()}
                self.assertEqual(2, len(created))
                self.assertEqual('infrastructure-ready', lifecycle.resume(h.lock, h.state)['phase'])
                self.assertEqual(created, {name: volume['metadata']['uid'] for name, volume in storage.volumes.items()})
                record = json.loads((h.state / 'local-pvs.json').read_bytes())
                self.assertEqual({name: storage.claims[claim]['metadata']['uid'] for name, (claim, _) in k3s_host.VOLUMES.items()},
                                 {name: row['claim'] for name, row in record['volumes'].items()})
                self.assertFalse(intent.exists())
                storage.verify()

    def test_prebound_interruption_refuses_unproven_or_partial_storage(self):
        h, storage = self.pending_storage()
        intent = h.state / 'cluster-create.intent'
        original = intent.read_bytes()
        intent.write_bytes(b'{}')
        with self.assertRaisesRegex(ValueError, 'pending storage identity'):
            lifecycle.resume(h.lock, h.state)
        intent.write_bytes(original)
        execute = lifecycle.execute
        for resource in ('pv', 'pvc'):
            def occupied(argv, **kwargs):
                if '--ignore-not-found' in argv and resource in argv:
                    return 'occupied'
                return execute(argv, **kwargs)
            with patch.object(lifecycle, 'execute', occupied), self.assertRaisesRegex(ValueError, 'pre-existing'):
                lifecycle.resume(h.lock, h.state)
        storage.parent.mkdir(mode=0o700)
        with self.assertRaisesRegex(ValueError, 'unexpected local storage'):
            lifecycle.resume(h.lock, h.state)
        self.assertTrue(storage.parent.is_dir())
        self.assertEqual(intent.read_bytes(), original)
        self.assertFalse(storage.volumes)
        self.assertFalse(any('import' in argv or 'install' in argv for argv, _ in h.calls))

    def fixture(self):
        tests = test_k3s_lifecycle.K3sLifecycleTests()
        self.addCleanup(tests.doCleanups)
        h = tests.setup_guest('amd64')
        self.enterContext(patch.object(k3s_host, 'PREBOUND_PROFILE', h.manifest['profile']))
        self.enterContext(patch.object(k3s_host, 'prebound_layout'))
        self.enterContext(patch.object(k3s_host, 'provision_volumes', return_value={}))
        self.enterContext(patch.object(k3s_host, 'verify_volumes', return_value=None))
        return h

    def test_fresh_only_and_complete_checks(self):
        h = self.fixture()
        self.assertEqual(lifecycle.bootstrap(h.lock, h.state)['phase'], 'infrastructure-ready')
        cmd = [a for a, _ in h.calls]
        self.assertEqual([a[a.index('--step')+1] for a in cmd if '--step' in a], ['bridge-node'])
        self.assertTrue(any('rollout' in a and 'deployment/coredns' in a for a in cmd))
        self.assertTrue(any('pvc' in a and 'wait' in a for a in cmd))
        self.assertTrue(any('get' in a and '--raw=/readyz' in a for a in cmd))
        self.assertEqual(sum('inspecti' in a for a in cmd), 14)
        h.calls.clear()
        self.assertEqual(lifecycle.resume(h.lock, h.state)['phase'], 'infrastructure-ready')
        cmd = [a for a, _ in h.calls]
        self.assertEqual([a[a.index('--step')+1] for a in cmd if '--step' in a], ['cluster'])
        self.assertFalse(any('install' in a or 'import' in a for a in cmd))

    def test_dns_failure_does_not_publish_ready(self):
        h = self.fixture()
        original = lifecycle.execute
        def fail(argv, **kwargs):
            if 'rollout' in argv and 'deployment/coredns' in argv:
                raise ValueError('rollout unavailable')
            return original(argv, **kwargs)
        with patch.object(lifecycle, 'execute', fail), self.assertRaisesRegex(ValueError, 'rollout unavailable'):
            lifecycle.bootstrap(h.lock, h.state)
        self.assertEqual(json.loads((h.state / 'bootstrap.json').read_bytes())['phase'], 'orka-ready')

    def test_overlap_checks_before_volume_mutations(self):
        tests = test_prebound.PreboundTests()
        self.addCleanup(tests.doCleanups)
        tests.setUp()
        barrier = Barrier(4, timeout=5)
        def read(argv, **kwargs):
            self.assertIn('--ignore-not-found', argv)
            barrier.wait()
            if 'pvc' in argv:raise ValueError('failed read')
            return ''
        with self.assertRaisesRegex(ValueError, 'failed read'):
            k3s_host.provision_volumes(tests.state, tests.cluster, read, tests.env)
        self.assertFalse(tests.parent.exists())

    def test_deployment_read_overlaps_node_verification_before_install(self):
        h = self.fixture()
        original = lifecycle.execute
        barrier = Barrier(2, timeout=5)
        def probe(argv, **kwargs):
            if '--for=create' in argv or 'bridge-node' in argv:
                barrier.wait()
            return original(argv, **kwargs)
        with patch.object(lifecycle, 'execute', probe):
            lifecycle.bootstrap(h.lock, h.state)
        imports = [a for a, _ in h.calls if 'import' in a]
        self.assertEqual(len(imports), 7)
        self.assertTrue(all('--local' in a and '--digests' in a and '--skip-digest-for-named' in a for a in imports))
        self.assertFalse(any('--no-unpack' in a for a in imports))

    def test_no_install_after_deployment_lookup_failure(self):
        h = self.fixture()
        original = lifecycle.execute
        def fail(argv, **kwargs):
            if '--for=create' in argv:
                raise ValueError('deployment unavailable')
            return original(argv, **kwargs)
        with patch.object(lifecycle, 'execute', fail), self.assertRaisesRegex(ValueError, 'deployment unavailable'):
            lifecycle.bootstrap(h.lock, h.state)
        self.assertFalse(any('install' in a for a, _ in h.calls))
        k3s_host.provision_volumes.assert_not_called()

    def test_revert_to_transfer_with_image_verification_on_retry(self):
        h = self.fixture()
        h.import_failures.append(ValueError('local unavailable'))
        lifecycle.bootstrap(h.lock, h.state)
        imports = [a for a, _ in h.calls if 'import' in a]
        self.assertEqual(sum('--local' in a for a in imports), 7)
        self.assertEqual(sum('--local' not in a for a in imports), 1)
        self.assertEqual(sum('inspecti' in a for a, _ in h.calls), 14)
