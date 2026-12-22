import copy
import json
import os
from pathlib import Path
import tempfile
from threading import Barrier
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import uuid

from guest import k3s_host as host, lifecycle


class PreboundTests(unittest.TestCase):
    def setUp(self):
        temp = self.enterContext(tempfile.TemporaryDirectory())
        self.setup_storage(Path(temp).resolve(), str(uuid.uuid4()))

    def setup_storage(self, state, installation):
        self.state = state
        self.parent = self.state / 'local-pvs'
        self.cluster = lifecycle.cluster_descriptor(self.state, installation, 'k3s-host')
        self.env = lifecycle.environment(self.state, self.cluster)
        self.mounts = ''
        self.volumes = {}
        self.claims = {}
        self.owner = host.OWNER
        self.enterContext(patch.object(host, 'RUN', self.state))
        self.chown = self.enterContext(patch.object(os, 'fchown'))
        before = Path.read_text
        metadata = Path.lstat

        def read(path, *args, **kwargs):
            if path == Path('/proc/self/mountinfo'):
                return self.mounts
            return before(path, *args, **kwargs)

        def lstat(path):
            item = metadata(path)
            if path.parent == self.parent:
                return SimpleNamespace(st_ino=item.st_ino, st_dev=item.st_dev, st_mode=item.st_mode,
                                       st_uid=self.owner, st_gid=host.OWNER)
            return item

        self.enterContext(patch.object(Path, 'read_text', read))
        self.enterContext(patch.object(Path, 'lstat', lstat))

    def execute(self, argv, env, *, stdin=None, timeout):
        self.assertEqual(argv[:3], ['kubectl', '--context', self.cluster['context']])
        self.assertEqual(env, self.env)
        if '--ignore-not-found' in argv:
            return ''
        if 'create' in argv:
            pv = json.loads(Path(stdin).read_bytes())
            self.assertEqual(pv['kind'], 'PersistentVolume')
            pv['metadata']['uid'] = str(uuid.uuid4())
            name = pv['metadata']['name']
            self.volumes[name] = pv
            return json.dumps(pv)
        self.assertIn('get', argv)
        return json.dumps(self.volumes[argv[-3]] if 'pv' in argv else self.claims[argv[-3]])

    def bind(self):
        binding = host.provision_volumes(self.state, self.cluster, self.execute, self.env)
        self.attach_claims()
        host.verify_volumes(self.state, self.cluster, self.execute, self.env, created=binding)

    def attach_claims(self):
        self.assertEqual(self.chown.call_count, 2)
        for name, (claim, size) in host.VOLUMES.items():
            pv = self.volumes[name]
            self.assertEqual(pv['spec']['persistentVolumeReclaimPolicy'], 'Retain')
            self.assertEqual(pv['spec']['local']['path'], str(self.parent / name))
            self.assertEqual(pv['spec']['claimRef'], {'name': claim, 'namespace': 'orka-system'})
            uid = str(uuid.uuid4())
            pv['spec']['claimRef']['uid'] = uid
            pv['status'] = {'phase': 'Bound'}
            self.claims[claim] = {
                'kind': 'PersistentVolumeClaim', 'status': {'phase': 'Bound'},
                'metadata': {'uid': uid, 'name': claim, 'namespace': 'orka-system',
                             'labels': {'app.kubernetes.io/managed-by': 'Helm'},
                             'annotations': {'meta.helm.sh/release-name': 'orka',
                                             'meta.helm.sh/release-namespace': 'orka-system'}},
                'spec': {'volumeName': name, 'storageClassName': '', 'accessModes': ['ReadWriteOnce'],
                         'volumeMode': 'Filesystem', 'resources': {'requests': {'storage': size}}},
            }

    def verify(self):
        host.verify_volumes(self.state, self.cluster, self.execute, self.env)

    def test_binding_reads_overlap_and_validate_without_rewriting(self):
        self.bind()
        receipt = self.state / 'local-pvs.json'
        original = receipt.read_bytes()
        barrier = Barrier(2 * len(host.VOLUMES), timeout=4)

        def concurrent(argv, **kwargs):
            barrier.wait()
            return self.execute(argv, **kwargs)

        host.verify_volumes(self.state, self.cluster, concurrent, self.env)
        self.assertEqual(receipt.read_bytes(), original)

    def test_failed_parallel_read_keeps_receipt_intact(self):
        self.bind()
        receipt = self.state / 'local-pvs.json'
        original = receipt.read_bytes()

        def failing(argv, **kwargs):
            if 'pvc' in argv:
                raise ValueError('claim unavailable')
            return self.execute(argv, **kwargs)

        with self.assertRaisesRegex(ValueError, 'claim unavailable'):
            host.verify_volumes(self.state, self.cluster, failing, self.env)
        self.assertEqual(receipt.read_bytes(), original)

    def test_reopen_preserves_local_data_and_claim_identity(self):
        self.bind()
        record = self.state / 'local-pvs.json'
        saved = record.read_bytes()
        self.assertEqual(record.stat().st_mode & 0o777, 0o600)
        data = self.parent / 'orka-store-local/session'
        data.write_bytes(b'fixture')
        self.verify()
        self.assertEqual(saved, record.read_bytes())
        self.assertEqual(data.read_bytes(), b'fixture')
        self.assertEqual(self.chown.call_count, 2)
        with self.assertRaisesRegex(ValueError, 'unexpected local storage'):
            host.provision_volumes(self.state, self.cluster, self.execute, self.env)

    def test_unclaimed_volumes_are_recorded_and_checked_before_the_install(self):
        synced = []
        with patch.object(host, 'sync_directory', synced.append):
            binding = host.provision_volumes(self.state, self.cluster, self.execute, self.env)
        # The parent and each volume directory's entry reach the disk before anything refers to them.
        self.assertEqual([self.state, self.parent, self.parent], synced)
        self.assertEqual(json.loads((self.state / 'local-pvs.json').read_bytes()), binding)
        self.assertEqual(binding, host.verify_volumes(self.state, self.cluster, self.execute, self.env))
        volume = self.volumes['orka-store-local']
        volume['metadata']['uid'] = str(uuid.uuid4())
        with self.assertRaisesRegex(ValueError, 'binding changed'):
            self.verify()

    def test_absent_record_cannot_be_repaired(self):
        self.bind()
        (self.state / 'local-pvs.json').unlink()
        with self.assertRaises(OSError):
            self.verify()

    def test_unexpected_cluster_claim_or_volume(self):
        for kind in ('pv', 'pvc'):
            def occupied(argv, **kwargs):
                return 'exists' if kind in argv else ''
            with self.assertRaisesRegex(ValueError, 'pre-existing'):
                host.provision_volumes(self.state, self.cluster, occupied, self.env)
            self.assertFalse(self.parent.exists())

    def test_changed_volume_or_claim_never_repaired(self):
        self.bind()
        name = 'orka-store-local'
        claim = 'orka-api-store'
        for change in (
            lambda v, c: v['metadata'].update(uid=str(uuid.uuid4())),
            lambda v, c: v['spec'].update(local={'path': '/etc'}),
            lambda v, c: v['spec'].update(persistentVolumeReclaimPolicy='Delete'),
            lambda v, c: v['spec'].update(nodeAffinity={}),
            lambda v, c: v['spec']['claimRef'].update(uid=str(uuid.uuid4())),
            lambda v, c: c['metadata'].update(uid=str(uuid.uuid4())),
            lambda v, c: c['metadata']['annotations'].update({'meta.helm.sh/release-name': 'foreign'}),
            lambda v, c: c['status'].update(phase='Pending'),
            lambda v, c: c['spec'].update(volumeName='orka-publisher-local'),
            lambda v, c: c['spec'].update(storageClassName='local-path'),
        ):
            with self.subTest(change=change):
                original = copy.deepcopy((self.volumes[name], self.claims[claim]))
                change(self.volumes[name], self.claims[claim])
                with self.assertRaises(ValueError):
                    self.verify()
                self.volumes[name], self.claims[claim] = original
        self.verify()

    def test_wrong_owner_replacement_and_symlink_refused(self):
        self.bind()
        self.owner = host.OWNER - 1
        with self.assertRaisesRegex(ValueError, 'unsafe retained'):
            self.verify()
        self.owner = host.OWNER
        path = self.parent / 'orka-store-local'
        original = self.state / 'saved'
        path.rename(original)
        path.symlink_to(original)
        with self.assertRaisesRegex(ValueError, 'unsafe retained'):
            self.verify()
        path.unlink()
        path.mkdir(mode=0o700)
        with self.assertRaisesRegex(ValueError, 'unsafe retained'):
            self.verify()

    def test_nested_mount_and_foreign_installation_refused(self):
        self.bind()
        self.mounts = '1 0 8:1 / ' + str(self.parent / 'orka-store-local/redirect') + ' rw - ext4 /dev/vda rw'
        with self.assertRaisesRegex(ValueError, 'mounted local'):
            self.verify()
        self.mounts = ''
        self.cluster['installationId'] = str(uuid.uuid4())
        with self.assertRaisesRegex(ValueError, 'storage identity'):
            self.verify()
