import importlib
import json
import lzma
import tarfile
import tempfile
import unittest
from pathlib import Path

from guest.offline import member
from guest.lock import VERSIONS
from unittest.mock import patch
from guest.tests.fixtures import encoded, lock, sha

SYNTHETIC_PROFILE = {'profile': 'native-fixture', 'profileSha256': 'a' * 64,
                     'kmxSourceCommit': '1' * 40, 'chartSha256': sha(b'synthetic-chart'), 'artifactsSha256': sha(b'{}')}


def native_inputs(root, architecture="amd64"):
    value = lock(root, architecture)
    value['kmxProfileSha256'] = 'a' * 64
    for name in ('kmx', 'kubectl', 'helm'):
        (root / name).write_bytes(name.encode())
        value['tools'].append({'name': name, 'path': name, 'version': 'v1', 'sha256': sha(name.encode())})
    (root / 'images.json').write_bytes(b'{}')
    value['tools'].append({'name': 'orka-images', 'path': 'images.json', 'version': 'v1', 'sha256': sha(b'{}')})
    rows = []
    for component in value['components'][:6]:
        name = component['name']
        with tarfile.open(root / component['archive']) as archive:
            index_value = json.load(member(archive, 'index.json'))
            index_value['manifests'][0]['platform'] = {'os': 'linux', 'architecture': architecture}
            index = encoded(index_value)
        (root / (name + '-index.json')).write_bytes(index)
        component.update(indexPath=name + '-index.json', indexDigest='sha256:' + sha(index))
        rows.append({'component': name, 'repository': component['repository'], 'manifestDigest': component['manifestDigest'], 'configDigest': component['configDigest'], 'indexPath': name + '-index.json', 'indexDigest': component['indexDigest'], 'manifestPath': name + '-manifest.json', 'configPath': name + '-config.json', 'pullPolicy': 'IfNotPresent'})
    node = {k: v for k, v in rows.pop(0).items() if k not in ('component', 'pullPolicy')}
    node['localRef'] = value['nodeLocalRef']
    manifest = {'schemaVersion': 'kmx-offline/v1', 'profile': 'native-fixture', 'profileSha256': value['kmxProfileSha256'], 'platform': {'os': 'linux', 'architecture': architecture}, 'kmx': {'version': 'v1', 'revision': '1' * 40, 'sha256': sha(b'kmx')}, 'orka': {'mode': 'source', 'identity': value['sourceCommit']}, 'chart': {'path': 'chart.tgz', 'sha256': value['orka']['chartSha256']}, 'artifacts': {'path': 'images.json', 'sha256': sha(b'{}')}, 'node': node, 'images': rows, 'components': {}}
    (root / 'install.json').write_bytes(encoded(manifest))
    value['tools'].append({'name': 'kmx-offline-manifest', 'path': 'install.json', 'version': 'v1', 'sha256': sha(encoded(manifest))})
    return value, manifest


@patch.dict(VERSIONS, {'sourceOfflineProfile': SYNTHETIC_PROFILE})
class OfflineTests(unittest.TestCase):
    def test_mutually_consistent_unapproved_profile_inputs_refuse_before_output(self):
        api = self.api()
        for mismatch in ('profile', 'profile-id', 'chart', 'descriptor', 'revision'):
            with self.subTest(mismatch=mismatch), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                value, manifest = native_inputs(root)
                policy = {'profile': 'native-fixture', 'profileSha256': 'a' * 64, 'kmxSourceCommit': '1' * 40,
                          'chartSha256': value['orka']['chartSha256'], 'artifactsSha256': sha(b'{}')}
                if mismatch == 'profile':
                    value['kmxProfileSha256'] = manifest['profileSha256'] = 'b' * 64
                elif mismatch == 'profile-id':
                    manifest['profile'] = 'unapproved-profile'
                elif mismatch == 'chart':
                    data = b'mutually consistent but unapproved chart'
                    (root / 'chart.tgz').write_bytes(data)
                    value['orka']['chartSha256'] = manifest['chart']['sha256'] = sha(data)
                elif mismatch == 'descriptor':
                    data = b'{"unapproved":true}'
                    (root / 'images.json').write_bytes(data)
                    next(t for t in value['tools'] if t['name'] == 'orka-images')['sha256'] = manifest['artifacts']['sha256'] = sha(data)
                else:
                    manifest['kmx']['revision'] = '2' * 40
                (root / 'install.json').write_bytes(encoded(manifest))
                value['tools'][-1]['sha256'] = sha(encoded(manifest))
                with patch.dict(VERSIONS, {'sourceOfflineProfile': policy}), self.assertRaisesRegex(ValueError, 'source offline'):
                    api.stage_bundle(value, source=root, out=root / 'out')
                self.assertFalse((root / 'out').exists())

    def api(self):
        try:
            return importlib.import_module('guest.offline')
        except ModuleNotFoundError:
            self.fail('offline bundle staging missing')

    def test_native_bundle_binds_original_kmx_schema_and_omits_future_fixtures(self):
        api = self.api()
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            value, manifest = native_inputs(root)
            out = root / 'out'
            result = api.stage_bundle(value, source=root, out=out)
            self.assertEqual(manifest, json.loads((out / 'install.json').read_bytes()))
            # The node ships once, as node.docker.tar; only the application images are OCI archives.
            self.assertEqual({'controller', 'ai-worker', 'general-worker', 'publisher', 'session-loader'}, {p.name.removesuffix('.oci.tar') for p in (out / 'components').iterdir()})
            self.assertFalse((out / 'components/telegram.oci.tar').exists())
            self.assertEqual(sha(b'kmx'), sha((out / 'tools/kmx').read_bytes()))
            with tarfile.open(out / 'node.docker.tar') as archive:
                loaded = json.load(member(archive, 'manifest.json'))
                self.assertEqual([value['nodeLocalRef']], loaded[0]['RepoTags'])
                # Layers are stored xz-compressed; docker load decompresses them and checks the diffIDs.
                self.assertTrue(loaded[0]['Layers'][0].endswith('.tar.xz'))
                self.assertEqual(b'synthetic non-bootable layer', lzma.decompress(member(archive, loaded[0]['Layers'][0]).read()))
            runtime_lock = json.loads((out / 'inputs.json').read_bytes())
            node = next(t for t in runtime_lock['tools'] if t['name'] == 'kind-node-docker')
            self.assertEqual(node['sha256'], sha((out / node['path']).read_bytes()))
            self.assertEqual('node.docker.tar', node['path'])
            # The node's component names that same archive rather than an OCI copy.
            component = next(c for c in runtime_lock['components'] if c['name'] == 'kind-node')
            self.assertEqual(('node.docker.tar', node['sha256']), (component['archive'], component['archiveSha256']))
            self.assertIn('install.json', result)

    def test_bundle_contents_and_hashes_are_exact(self):
        api = self.api()
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            value, manifest = native_inputs(root)
            out = root / 'out'
            result = api.stage_bundle(value, source=root, out=out)
            files = {str(p.relative_to(out)) for p in out.rglob('*') if p.is_file()}
            expected = {'install.json', 'inputs.json', 'node.docker.tar', 'chart.tgz', 'images.json',
                        'tools/kmx', 'tools/kind', 'tools/helm', 'tools/kubectl'}
            for row in [manifest['node'], *manifest['images']]:
                expected |= {row['indexPath'], row['manifestPath'], row['configPath']}
            expected |= {'components/' + row['component'] + '.oci.tar' for row in manifest['images']}
            self.assertEqual(expected, files)
            self.assertNotIn('components/kind-node.oci.tar', files)
            # Every shipped file is hashed into the build receipt, and nothing else is.
            self.assertEqual(files, set(result))
            for name, digest in result.items():
                self.assertEqual(digest, sha((out / name).read_bytes()), name)
            # The runtime lock's archives are exactly the shipped archives, each once.
            runtime_lock = json.loads((out / 'inputs.json').read_bytes())
            archives = [c['archive'] for c in runtime_lock['components'] if c['name'] in api.NATIVE]
            self.assertEqual(sorted(['node.docker.tar'] + ['components/' + r['component'] + '.oci.tar' for r in manifest['images']]), sorted(archives))
            for component in runtime_lock['components']:
                if component['name'] in api.NATIVE:
                    self.assertEqual(component['archiveSha256'], result[component['archive']])

    def test_runtime_input_identity_does_not_depend_on_dropping_the_oci_node(self):
        from guest.lock import input_identity
        api = self.api()
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            value, _ = native_inputs(root)
            out = root / 'out'
            api.stage_bundle(value, source=root, out=out)
            runtime_lock = json.loads((out / 'inputs.json').read_bytes())
            # A journal written by a bundle that still shipped components/kind-node.oci.tar
            # recorded the same identity: archive paths and hashes are not part of it.
            previous = json.loads(json.dumps(runtime_lock))
            next(c for c in previous['components'] if c['name'] == 'kind-node').update(archive='components/kind-node.oci.tar', archiveSha256='0' * 64)
            self.assertEqual(input_identity(previous), input_identity(runtime_lock))

    def test_kmx_short_node_repository_maps_to_explicit_docker_registry(self):
        api = self.api()
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            value, manifest = native_inputs(root)
            value['components'][0]['repository'] = 'docker.io/kindest/node'
            manifest['node']['repository'] = 'kindest/node'
            (root / 'install.json').write_bytes(encoded(manifest))
            value['tools'][-1]['sha256'] = sha(encoded(manifest))
            api.stage_bundle(value, source=root, out=root / 'out')
            self.assertTrue((root / 'out/inputs.json').is_file())

    def test_bundle_path_collision_is_rejected_before_output(self):
        api = self.api()
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            value, manifest = native_inputs(root)
            manifest['chart']['path'] = 'tools/kmx'
            (root / 'install.json').write_bytes(encoded(manifest))
            value['tools'][-1]['sha256'] = sha(encoded(manifest))
            with self.assertRaisesRegex(ValueError, 'bundle destination collision'):
                api.stage_bundle(value, source=root, out=root / 'out')
            self.assertFalse((root / 'out').exists())

    def test_converter_rejects_replaced_config_blob_bytes(self):
        import io
        api = self.api()
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            value, _ = native_inputs(root)
            node = value['components'][0]
            path = root / node['archive']
            with tarfile.open(path) as archive:
                entries = [(m.name, member(archive, m.name).read()) for m in archive if m.isfile()]
            with tarfile.open(path, 'w') as archive:
                for name, data in entries:
                    if name == 'blobs/sha256/' + node['configDigest'][7:]:
                        changed = json.loads(data)
                        changed['config'] = {'Labels': {'replaced': 'true'}}
                        data = encoded(changed)
                    entry = tarfile.TarInfo(name)
                    entry.size = len(data)
                    archive.addfile(entry, io.BytesIO(data))
            with self.assertRaisesRegex(ValueError, 'node config identity'):
                api.docker_archive(node, root, root / 'node.docker.tar', value['nodeLocalRef'])

    def test_mismatched_manifest_refuses_before_staging(self):
        api = self.api()
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            value, manifest = native_inputs(root)
            manifest['node']['configDigest'] = 'sha256:' + 'b' * 64
            (root / 'install.json').write_bytes(encoded(manifest))
            value['tools'][-1]['sha256'] = sha(encoded(manifest))
            with self.assertRaisesRegex(ValueError, 'identity'):
                api.stage_bundle(value, source=root, out=root / 'out')
            self.assertFalse((root / 'out').exists())
