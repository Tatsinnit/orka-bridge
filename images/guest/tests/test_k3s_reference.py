import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest
import uuid
from unittest.mock import patch

from guest import boot_test, infrastructure_test, lifecycle
from guest.tests import test_boot_test, test_task_fixture


class K3sReferenceTests(unittest.TestCase):
    def setUp(self):
        self.installation = str(uuid.uuid4())
        self.engine = 'k3s-host'
        self.base = dict(schemaVersion='bridge-guest-base/v1', sentinel=True, stateBeforeDaemons=True,
                         machineIdBeforeSystemd=True, controlPort=True, credentialsType='tmpfs',
                         engine=self.engine, runtimeVerified=True, k3sRoot='/var/lib/bridge/k3s',
                         containerdRoot='/var/lib/bridge/k3s/agent/containerd',
                         runtimeSocket='/run/k3s/containerd/containerd.sock')

    def test_instrument_uses_owned_services_and_masks_only_the_interruption_case(self):
        for case in ('base', 'interrupted', 'restart', 'infrastructure', 'offline-tasks'):
            with self.subTest(case=case), patch.object(boot_test, 'run') as run:
                hooks = boot_test.instrument(Path('os.qcow2'), case, self.engine)
                unit = 'reference-check-k3s.service' if case == 'base' else 'infrastructure-check-k3s.service'
                self.assertIn(unit, hooks)
                service = (boot_test.FIXTURES / unit).read_text()
                self.assertNotIn('docker.service', service)
                self.assertIn('bridge-state.service', service)
                self.assertIn('bridge-infrastructure.service', service)
                self.assertEqual(case == 'interrupted', 'ln -sf /dev/null /etc/systemd/system/bridge-infrastructure.service' in run.call_args.args[0][-1])
                # The restricted network has no DHCP router; without this route K3s cannot choose its IPv4 address.
                self.assertIn('Gateway=10.0.2.2', (boot_test.FIXTURES / 'k3s-network.conf').read_text())
                argv = run.call_args.args[0]
                route = str(boot_test.FIXTURES / 'k3s-network.conf') + ':/etc/systemd/network/80-bridge.network.d/reference.conf'
                self.assertLess(argv.index('/etc/systemd/network/80-bridge.network.d'), argv.index(route))
                self.assertEqual(case == 'offline-tasks', 'task-check.py' in hooks)
        with patch.object(boot_test, 'run') as run, self.assertRaises(ValueError):
            boot_test.instrument(Path('os.qcow2'), 'base', 'unknown')
        run.assert_not_called()

    def test_base_receipt_is_engine_specific(self):
        def read(engine=self.engine, **changes):
            row = dict(self.base, installationId=self.installation, stateUuid=self.installation,
                       machineId=uuid.UUID(self.installation).hex)
            row.update(changes)
            return boot_test.parse_result('BRIDGE_BASE ' + json.dumps(row), self.installation, engine)
        self.assertTrue(read()['runtimeVerified'])
        for changes in ({'runtimeVerified': False}, {'dockerRoot': '/var/lib/bridge/docker'},
                        {'runtimeSocket': '/tmp/other'}, {'k3sRoot': '/tmp/other'}):
            with self.assertRaises(ValueError):
                read(**changes)
        with self.assertRaisesRegex(ValueError, 'base engine mismatch'):
            read('kind')

    def test_checker_uses_the_bound_k3s_descriptor_only(self):
        checker = test_boot_test.ReferenceTests().checker_helpers()['checker_target']
        with tempfile.TemporaryDirectory() as temp:
            state = Path(temp)
            target = lifecycle.cluster_descriptor(state, self.installation, self.engine)
            lifecycle.publish_cluster(state, target)
            context, env = checker(state, self.installation, self.engine)
            self.assertEqual(context, target['context'])
            self.assertNotIn('DOCKER_HOST', env)
            self.assertEqual(env['KMX_CLUSTER_DESCRIPTOR'], str(state / 'cluster.json'))
            with self.assertRaises(ValueError):
                checker(state, self.installation, 'kind')

    def test_task_gate_rechecks_host_node_and_descriptor_before_staging(self):
        api = test_task_fixture.FixtureTests().api()
        target = lifecycle.cluster_descriptor(api.STATE.parent, self.installation, self.engine)
        env = lifecycle.environment(api.STATE.parent, target)
        node = {'Id': '1' * 64, 'State': {'Running': True}}
        seed = {'installationId': self.installation}
        journal = dict(seed, inputIdentity='bound')
        args = [env, target['context'], node['Id'], seed, journal, lifecycle.BUNDLE, {}]
        with patch.dict(sys.modules, lifecycle=lifecycle), patch.object(lifecycle, 'load_lock', return_value={'engine': self.engine}), \
                patch.object(lifecycle, 'input_identity', return_value='bound'), patch.object(Path, 'read_bytes', return_value=json.dumps(seed).encode()), \
                patch.object(lifecycle, 'existing_cluster', return_value=target) as descriptor, \
                patch.object(lifecycle, 'node_inventory', return_value=[node]) as inventory:
            api.verify_k3s_node(*args)
            for index, value in ((0, dict(env, DOCKER_HOST='other')), (1, 'kind-other'), (2, '2' * 64),
                                 (3, {}), (4, dict(journal, inputIdentity='other')), (5, Path('/tmp/untrusted'))):
                changed = args.copy()
                changed[index] = value
                with self.subTest(index=index), self.assertRaises(ValueError):
                    api.verify_k3s_node(*changed)
            inventory.return_value = []
            with self.assertRaises(ValueError):
                api.verify_k3s_node(*args)
            descriptor.return_value = None
            with self.assertRaisesRegex(ValueError, 'context refused'):
                api.verify_k3s_node(*args)

    def test_receipt_cannot_substitute_kind_or_omit_authorities(self):
        proof = {name: 'a' * 64 for name in infrastructure_test.K3S_DIGESTS}
        proof.update(nodeUID=str(uuid.uuid4()), namespaceUID=str(uuid.uuid4()), snapshotUID=str(uuid.uuid4()),
                     nodeIds=['1' * 64])
        result = dict(schemaVersion='bridge-infrastructure-test/v1', phase='infrastructure-ready', engine=self.engine,
                      noProvider=True, workerFlagsVerified=True, orkaServing=True, fingerprints=proof)
        check = infrastructure_test.check_result
        check(self.engine, result, result['phase'])
        for name in proof:
            incomplete = proof.copy()
            del incomplete[name]
            with self.subTest(name=name), self.assertRaises(ValueError):
                check(self.engine, dict(result, fingerprints=incomplete), result['phase'])
        with self.assertRaisesRegex(ValueError, 'engine'):
            check('kind', result, result['phase'])
        interrupted = dict(phase='cluster-ready', engine=self.engine, nodeIds=['1' * 64], importInterrupted=True)
        check(self.engine, interrupted, 'cluster-ready')
        with self.assertRaises(ValueError):
            check(self.engine, dict(interrupted, importInterrupted=False), 'cluster-ready')

    def test_restart_identity_and_independent_install_are_required(self):
        api = infrastructure_test
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            image = root / 'os.qcow2'
            image.write_bytes(b'factory')
            lock = {'engine': self.engine, 'architecture': 'amd64'}
            build = {'sha256': api.file_hash(image), 'inputSha256': hashlib.sha256(api.encoded(lock)).hexdigest()}
            (root / 'build.json').write_text(json.dumps(build))
            first = {name: 'a' * 64 for name in api.K3S_DIGESTS}
            first.update(nodeUID=str(uuid.uuid4()), namespaceUID=str(uuid.uuid4()), snapshotUID=str(uuid.uuid4()),
                         nodeIds=['1' * 64])
            second = {name: 'b' * 64 for name in api.K3S_DIGESTS}
            second.update(nodeUID=str(uuid.uuid4()), namespaceUID=str(uuid.uuid4()), snapshotUID=str(uuid.uuid4()),
                          nodeIds=['2' * 64])

            def run(case, target, replacement, auth=False):
                fingerprints = iter([first, replacement])

                def boot(image, path, installation, *args, engine, **kwargs):
                    self.assertEqual(engine, self.engine)
                    base = dict(self.base, machineId=uuid.UUID(installation).hex,
                                installationId=installation, stateUuid=installation)
                    result = dict(schemaVersion='bridge-infrastructure-test/v1', phase='infrastructure-ready',
                                  engine=engine, noProvider=True, workerFlagsVerified=True, orkaServing=True,
                                  fingerprints=next(fingerprints), priorCredentialsRejectedOnReachableTarget=auth)
                    serial = 'BRIDGE_BASE ' + json.dumps(base) + '\nBRIDGE_INFRA ' + json.dumps(result)
                    return {'serial': serial, 'runtimeFrames': [{}] * 6}

                with patch.object(api, 'load_lock', return_value=lock), \
                        patch.object(api, 'image_info', return_value={'virtual-size': 16 * 1024**3}), \
                        patch.object(api, 'boot_case', side_effect=boot), \
                        patch.object(api, 'network_evidence', return_value={'externalIpv4TcpPackets': 0, 'externalIpv4Packets': 0, 'externalIpv6Packets': 0, 'dnsQueries': []}):
                    return api.infrastructure(image, root / 'lock', root / target, case)

            self.assertFalse(run('restart', 'reopen', first)['publicationReady'])
            self.assertFalse(run('infrastructure', 'new', second, True)['publicationReady'])
            with self.assertRaisesRegex(ValueError, 'restart changed persistent identity'):
                run('restart', 'wrong-node', second)
            with self.assertRaisesRegex(ValueError, 'cross-install auth'):
                run('infrastructure', 'missing-auth', second)
            with self.assertRaisesRegex(ValueError, 'identity was cloned'):
                run('infrastructure', 'copied-authority', dict(second, **{'client-ca.crt': first['client-ca.crt']}), True)
