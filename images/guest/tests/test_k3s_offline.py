import copy
from pathlib import Path
import tempfile
import subprocess
import unittest
from unittest.mock import patch

from guest import lock as policy
from guest.build import verify_os_inputs
from guest.cache import collect, inspect_archive
from guest.offline import stage_bundle
from guest.tests.fixtures import encoded, sha
from guest.tests.test_model_images import model_inputs
from guest.tests.test_offline import SYNTHETIC_PROFILE
from guest.tests.test_runtime import runtime_inputs


def tool(lock, name):
    return next(t for t in lock['tools'] if t['name'] == name)


def update_manifest(root, value, manifest):
    data = encoded(manifest)
    (root / 'install.json').write_bytes(data)
    tool(value, 'kmx-offline-manifest')['sha256'] = sha(data)


def k3s_inputs(root, architecture='amd64'):
    value, manifest, pins = model_inputs(root, architecture)
    value['engine'] = 'k3s-host'
    manifest['kmx']['revision'] = '2' * 40
    update_manifest(root, value, manifest)
    config = policy.k3s_policy()
    config['localKmx'][architecture] = manifest['kmx'].copy()
    platform = config['platforms'][architecture]
    platform['kindSha256'] = tool(value, 'kind')['sha256']
    for name in ('k3s', 'k3s-airgap'):
        data = ('fixture-' + name + '-' + architecture).encode()
        asset = platform[name]
        asset.update(sha256=sha(data), bytes=len(data))
        (root / asset['asset']).write_bytes(data)
        value['tools'].append(dict(name=name, version=config['version'], path=asset['asset'], sha256=sha(data)))
    return value, manifest, pins, config


@patch.dict(policy.VERSIONS, {'sourceOfflineProfile': SYNTHETIC_PROFILE})
class K3sOfflineTests(unittest.TestCase):
    def test_stages_only_runtime_inputs_and_preserves_identity(self):
        for arch in ('amd64', 'arm64'):
            with self.subTest(architecture=arch), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                value, manifest, pins, config = k3s_inputs(root, arch)
                cache, out = root / 'cache', root / 'out'
                with patch.object(policy, 'MODEL_IMAGES', pins), patch.object(policy, 'k3s_policy', return_value=config):
                    policy.validate_lock(value, production=False)
                    collect(value, cache, source=root)
                    collected = policy.load_lock(cache / 'inputs.json')
                    with patch('guest.offline.docker_archive', side_effect=AssertionError):
                        hashes = stage_bundle(collected, source=cache, out=out)
                    staged = policy.load_lock(out / 'inputs.json')
                    policy.validate_source_offline(staged, manifest)
                    for lock in (collected, staged):
                        self.assertEqual(policy.input_identity(value), policy.input_identity(lock))
                    for component in policy.model_images(staged):
                        inspect_archive(component, out, arch)
                self.assertEqual((root / 'install.json').read_bytes(), (out / 'install.json').read_bytes())
                self.assertEqual({'kmx', 'k3s', 'helm', 'kubectl'}, {f.name for f in (out / 'tools').iterdir()})
                self.assertEqual(tool(value, 'kind')['sha256'], tool(staged, 'kind')['sha256'])
                self.assertNotIn('kind-node-docker', {t['name'] for t in staged['tools']})
                self.assertFalse((out / 'node.docker.tar').exists())
                self.assertFalse((out / 'components/kind-node.oci.tar').exists())
                self.assertEqual(7, len(list((out / 'components').iterdir())))
                self.assertEqual(set(hashes), {f.relative_to(out).as_posix() for f in out.rglob('*') if f.is_file()})
                for key in ('indexPath', 'manifestPath', 'configPath'):
                    path = manifest['node'][key]
                    self.assertEqual(manifest['node'][key.replace('Path', 'Digest')][7:], hashes[path])
                for name, path, mode in [('k3s', 'tools/k3s', 0o755),
                                         ('k3s-airgap', f'k3s/k3s-airgap-images-{arch}.tar.zst', 0o644)]:
                    self.assertEqual(path, tool(staged, name)['path'])
                    self.assertEqual(mode, (out / path).stat().st_mode & 0o777)
                    self.assertEqual(tool(value, name)['sha256'], hashes[path])
                    self.assertEqual(hashes[path], policy.file_hash(out / path))

    def test_bundled_client_is_pinned_to_k3s_and_requires_owned_config(self):
        launcher = Path(policy.__file__).parent / 'rootfs/k3s-kubectl'
        self.assertEqual(policy.file_hash(launcher), policy.K3S_KUBECTL_SHA256)
        for env in ({}, {'KUBECONFIG': '/etc/rancher/k3s/k3s.yaml'}, {'KUBECONFIG': ''}):
            self.assertEqual(subprocess.run(['/bin/sh', launcher], env=env, capture_output=True).returncode, 64)
        for arch in ('arm64', 'amd64'):
            with self.subTest(arch=arch), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                value, _, pins, config = k3s_inputs(root, arch)
                prior = policy.input_identity(value)
                client = tool(value, 'kubectl')
                client.update(version='k3s-kubectl/' + config['version'], sha256=policy.file_hash(launcher))
                (root / client['path']).write_bytes(launcher.read_bytes())
                self.assertNotEqual(prior, policy.input_identity(value))
                with patch.object(policy, 'MODEL_IMAGES', pins), patch.object(policy, 'k3s_policy', return_value=config):
                    out = root / 'out'
                    stage_bundle(value, source=root, out=out)
                    staged = out / 'tools/kubectl'
                    self.assertEqual(staged.read_bytes(), launcher.read_bytes())
                    self.assertEqual(staged.stat().st_mode & 0o777, 0o755)
                    for field, replacement in [('sha256', '1'*64), ('version', 'v0.0.1')]:
                        changed = copy.deepcopy(value)
                        tool(changed, 'kubectl')[field] = replacement
                        with self.assertRaisesRegex(ValueError, 'K3s kubectl launcher'):
                            policy.validate_lock(changed, production=False)

    def test_lock_accepts_runtime_provenance_and_pinned_builder_tools(self):
        for arch in ('arm64', 'amd64'):
            with self.subTest(architecture=arch), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                value, _, pins, config = k3s_inputs(root, arch)
                runtime_inputs(root, value)
                for name in ('qemu-img', 'guestfish', 'virt-resize', 'virt-customize', 'unmkinitramfs', 'readelf', 'dpkg-query'):
                    (root / name).write_bytes(name.encode())
                    value['tools'].append(dict(name=name, path=name, version='v1', sha256=sha(name.encode())))
                with patch.object(policy, 'MODEL_IMAGES', pins), patch.object(policy, 'k3s_policy', return_value=config):
                    policy.validate_lock(value, production=False)
                    report = verify_os_inputs(value, source=root)
                    self.assertFalse(report['publicationReady'])
                    changed = copy.deepcopy(value)
                    tool(changed, 'virt-customize')['name'] = 'unrecognized-builder'
                    with self.assertRaisesRegex(ValueError, 'closure'):
                        policy.validate_lock(changed, production=False)
                    (root / 'virt-customize').write_bytes(b'not the pinned executable')
                    with self.assertRaisesRegex(ValueError, 'checksum'):
                        verify_os_inputs(value, source=root)

    def test_kind_identity_stays_stable_and_k3s_identity_tracks_engine_and_tools(self):
        with tempfile.TemporaryDirectory() as temp:
            value, _, _, _ = k3s_inputs(Path(temp))
            identity = policy.input_identity(value)
            legacy = {k: v for k, v in value.items() if k != 'engine'}
            self.assertNotEqual(identity, policy.input_identity(legacy))
            self.assertEqual(policy.input_identity(legacy), policy.input_identity(dict(legacy, engine='kind')))
            self.assertEqual(('kmx', 'kind', 'helm', 'kubectl'), policy.guest_tool_names(legacy))
            for name in ('kind', 'kmx', 'k3s', 'k3s-airgap'):
                for field in ('version', 'sha256'):
                    changed = copy.deepcopy(value)
                    tool(changed, name)[field] = 'f' * 64
                    self.assertNotEqual(identity, policy.input_identity(changed))

    def test_rejects_invalid_sources_even_with_matching_preview_identity(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            value, _, pins, config = k3s_inputs(root)
            with patch.object(policy, 'MODEL_IMAGES', pins), patch.object(policy, 'k3s_policy', return_value=config):
                previews = {value['sourceCommit']: {value['architecture']: policy.input_identity(value)}}
                with self.assertRaisesRegex(ValueError, 'local v2 source'):
                    policy.validate_lock(value, production=True, source_previews=previews)
                for error in ('release', 'unknown', 'downgrade', 'legacy', 'docker', 'gateway', 'profile', 'chart'):
                    with self.subTest(error=error):
                        changed = copy.deepcopy(value)
                        if error == 'release':
                            changed['orka']['mode'] = 'release'
                        elif error == 'unknown':
                            changed['engine'] = 'k3s'
                        elif error == 'downgrade':
                            del changed['engine']
                        elif error == 'legacy':
                            changed['schemaVersion'] = 'bridge-guest-inputs/v1'
                            changed['components'] = [c for c in changed['components'] if c['name'] != 'model-launcher']
                        elif error == 'docker':
                            changed['tools'].append(dict(tool(value, 'kind'), name='kind-node-docker'))
                        elif error == 'gateway':
                            next(c for c in changed['components'] if c['name'] == 'vekil')['manifestDigest'] = 'sha256:' + '9' * 64
                        elif error == 'profile':
                            changed['kmxProfileSha256'] = '0' * 64
                        else:
                            changed['orka']['chartSha256'] = '9' * 64
                        with self.assertRaises(ValueError):
                            policy.validate_lock(changed, production=False)
                for t in value['tools']:
                    with self.subTest(missing=t['name']):
                        changed = copy.deepcopy(value)
                        changed['tools'].remove(t)
                        with self.assertRaises(ValueError):
                            policy.validate_lock(changed, production=False)

    def test_rejects_kind_only_and_unpinned_kmx(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            value, manifest, pins, config = k3s_inputs(root)
            with patch.object(policy, 'MODEL_IMAGES', pins), patch.object(policy, 'k3s_policy', return_value=config):
                local = config['localKmx']['amd64']
                for fields in ({'revision': SYNTHETIC_PROFILE['kmxSourceCommit']},
                               {'version': 'v2'}, {'sha256': 'b' * 64}):
                    with self.subTest(fields=fields), patch.dict(local, fields), self.assertRaisesRegex(ValueError, 'kmx pins'):
                        policy.validate_lock(value, production=False)
                with patch.dict(config['platforms']['amd64'], {'kindOnlyKmxSha256': local['sha256']}):
                    with self.assertRaisesRegex(ValueError, 'kmx pins'):
                        policy.validate_lock(value, production=False)
                manifest['kmx']['revision'] = SYNTHETIC_PROFILE['kmxSourceCommit']
                update_manifest(root, value, manifest)
                with self.assertRaisesRegex(ValueError, 'kmx revision'):
                    stage_bundle(value, source=root, out=root / 'out')
                config['localKmx'].clear()
                with self.assertRaisesRegex(ValueError, 'no local K3s kmx'):
                    policy.validate_lock(value, production=False)
                self.assertFalse((root / 'out').exists())

    def test_checks_inputs_including_build_only_kind_before_output(self):
        for name in ('kind', 'kmx', 'k3s', 'k3s-airgap'):
            with self.subTest(name=name), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                value, _, pins, config = k3s_inputs(root)
                with patch.object(policy, 'MODEL_IMAGES', pins), patch.object(policy, 'k3s_policy', return_value=config):
                    item = tool(value, name)
                    (root / item['path']).write_bytes(b'changed')
                    with self.assertRaisesRegex(ValueError, 'checksum'):
                        stage_bundle(value, source=root, out=root / 'out')
                    item['sha256'] = sha(b'changed')
                    with self.assertRaises(ValueError):
                        stage_bundle(value, source=root, out=root / 'out')
                    self.assertFalse((root / 'out').exists())

    def test_rejects_wrong_platform_version_and_reserved_destinations(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            value, manifest, pins, config = k3s_inputs(root)
            with patch.object(policy, 'MODEL_IMAGES', pins), patch.object(policy, 'k3s_policy', return_value=config):
                for name in ('k3s', 'k3s-airgap'):
                    other = config['platforms']['arm64'][name]['sha256']
                    for change in ({'sha256': other}, {'version': 'v1.35.10+k3s1'}):
                        with patch.dict(tool(value, name), change), self.assertRaisesRegex(ValueError, 'K3s platform pins'):
                            policy.validate_lock(value, production=False)
                for path in ('node.docker.tar', 'tools/kind', 'components/kind-node.oci.tar',
                             'tools/k3s', 'k3s/k3s-airgap-images-amd64.tar.zst'):
                    with self.subTest(path=path):
                        manifest['chart']['path'] = path
                        update_manifest(root, value, manifest)
                        with self.assertRaises(ValueError):
                            stage_bundle(value, source=root, out=root / 'out')
                        self.assertFalse((root / 'out').exists())
