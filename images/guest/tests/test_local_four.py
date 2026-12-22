import copy
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from guest import lock
from guest.tests.test_k3s_offline import k3s_inputs, tool
from guest.tests.test_offline import SYNTHETIC_PROFILE


class FourImageTests(unittest.TestCase):
    def test_builder_unit_and_archive_must_match(self):
        source = Path(lock.__file__).with_name('rootfs') / 'bridge-k3s-four.service'
        service = source.read_bytes()
        pins = lock.k3s_policy()
        for arch, platform in pins['platforms'].items():
            chosen = platform['localFour']
            archive = dict(sha256=chosen['sha256'], version=pins['version'])
            size = chosen['bytes']
            lock.check_airgap_service(archive, service, size)
            for unit, length in ((service.replace(b'--disable-helm-controller ', b''), size), (service.replace(b'traefik,', b''), size), (service, size + 1)):
                with self.assertRaisesRegex(ValueError, 'pinned service'):
                    lock.check_airgap_service(archive, unit, length)
            other = 'amd64' if arch == 'arm64' else 'arm64'
            with self.assertRaises(ValueError):
                lock.airgap_selection(pins, other, archive)
            for key in ('version', 'upstreamSha256', 'sha256'):
                changed = copy.deepcopy(pins)
                changed['platforms'][arch]['localFour'][key] = '0' * 64
                with self.assertRaises(ValueError):
                    lock.airgap_selection(changed, arch, archive)
        with self.assertRaises(ValueError):
            lock.check_airgap_service(dict(sha256='0'*64), service, 0)

    @patch.dict(lock.VERSIONS, {'sourceOfflineProfile': SYNTHETIC_PROFILE})
    def test_selection_is_local_and_changes_guest_identity(self):
        for arch in ('arm64', 'amd64'):
            with tempfile.TemporaryDirectory() as tmp:
                value, _, models, pins = k3s_inputs(Path(tmp), arch)
                platform = pins['platforms'][arch]
                platform['localFour']['upstreamSha256'] = platform['k3s-airgap']['sha256']
                with patch.object(lock, 'MODEL_IMAGES', models), patch.object(lock, 'k3s_policy', return_value=pins):
                    lock.validate_lock(value, production=False)
                    original = lock.input_identity(value)
                    tool(value, 'k3s-airgap')['sha256'] = platform['localFour']['sha256']
                    lock.validate_lock(value, production=False)
                    self.assertNotEqual(original, lock.input_identity(value))
                    with self.assertRaisesRegex(ValueError, 'local v2'):
                        lock.validate_lock(value, production=True)
