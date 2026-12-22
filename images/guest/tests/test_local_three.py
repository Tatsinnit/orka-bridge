from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from guest import lock
from guest.tests.test_k3s_offline import k3s_inputs, tool
from guest.tests.test_offline import SYNTHETIC_PROFILE


class ThreeImageTests(unittest.TestCase):
    def test_prebound_archive_requires_matching_unit_architecture_and_size(self):
        root = Path(lock.__file__).parent / 'rootfs'
        service = (root / 'bridge-k3s-prebound.service').read_bytes()
        for arg in (b'local-storage', b'--disable-helm-controller', b'--flannel-backend=host-gw'):
            self.assertIn(arg, service)
        self.assertNotIn(b'disable-network-policy', service)
        self.assertNotIn(b'coredns', service)
        pins = lock.k3s_policy()
        for arch, platform in pins['platforms'].items():
            selected = platform['localThree']
            archive = dict(sha256=selected['sha256'], version=pins['version'])
            self.assertEqual(lock.airgap_service(pins, arch, archive), 'bridge-k3s-prebound.service')
            lock.check_airgap_service(archive, service, selected['bytes'])
            with self.assertRaises(ValueError):
                lock.check_airgap_service(archive, service, selected['bytes'] + 1)
            with self.assertRaises(ValueError):
                lock.check_airgap_service(archive, (root / 'bridge-k3s-four.service').read_bytes(), selected['bytes'])
            with self.assertRaises(ValueError):
                lock.airgap_service(pins, 'amd64' if arch == 'arm64' else 'arm64', archive)

    def test_dynamic_consumers_cannot_select_prebound_archive(self):
        for arch in ('arm64', 'amd64'):
            with tempfile.TemporaryDirectory() as tmp:
                value, manifest, models, pins = k3s_inputs(Path(tmp), arch)
                platform = pins['platforms'][arch]
                platform['localThree']['upstreamSha256'] = platform['k3s-airgap']['sha256']
                tool(value, 'k3s-airgap')['sha256'] = platform['localThree']['sha256']
                selected = dict(SYNTHETIC_PROFILE)
                with patch.dict(lock.VERSIONS, {'sourceOfflineProfile': selected}), patch.object(
                        lock, 'MODEL_IMAGES', models), patch.object(lock, 'k3s_policy', return_value=pins):
                    with self.assertRaisesRegex(ValueError, 'local storage controller'):
                        lock.validate_lock(value, production=False)
                    manifest['profile'] = lock.PREBOUND_PROFILE
                    pins['prebound'] = dict(profile=lock.PREBOUND_PROFILE, kmx={arch: manifest['kmx'].copy()},
                                             **{k: selected[k] for k in ('chartSha256', 'artifactsSha256', 'profileSha256')})
                    manifest['components'] = {'agent-hosts': False, 'execution-workspace-dispatch': False,
                                              'store': True, 'publisher': True}
                    lock.validate_lock(value, production=False)
                    lock.validate_source_offline(value, manifest)
                    for flag in manifest['components']:
                        with patch.dict(manifest['components'], {flag: not manifest['components'][flag]}):
                            with self.assertRaisesRegex(ValueError, 'component mismatch'):
                                lock.validate_source_offline(value, manifest)
                    with self.assertRaisesRegex(ValueError, 'local v2'):
                        lock.validate_lock(value, production=True)
