"""Synthetic archive round trips and corruption. Needs Python 3.14 for compression.zstd; CI has a job for it."""
import copy
import gzip
import io
import json
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

try:
    from compression import zstd

    from guest import select_airgap as airgap
except ModuleNotFoundError as error:
    if error.name not in ('compression', 'compression.zstd'):
        raise
    raise unittest.SkipTest('needs Python 3.14') from error

OCI, DOCKER = airgap.OCI, airgap.DOCKER
SELECTIONS = {
    'localFour': (False, 'four', airgap.KEEP, ['helm-controller', 'metrics-server', 'servicelb', 'traefik']),
    'localThree': (True, 'three', airgap.KEEP - {'rancher/local-path-provisioner:v0.0.37'},
                   ['helm-controller', 'local-storage', 'metrics-server', 'servicelb', 'traefik']),
}


class Archive:
    """A stock-shaped archive with one small image per expected tag, half of them in Docker media types."""

    def __init__(self, arch):
        self.arch = arch
        self.blobs = {}
        self.rows, self.docker = [], []
        self.layout = {'imageLayoutVersion': '1.0.0'}
        for number, tag in enumerate(sorted(airgap.ALL)):
            self.add(tag, docker=number % 2 == 1)

    def blob(self, data):
        self.blobs[airgap.digest(data)] = data
        return {'digest': 'sha256:' + airgap.digest(data), 'size': len(data)}

    def add(self, tag, *, docker=False, arch=None, diff_ids=None):
        arch = arch or self.arch
        kinds = ((DOCKER + 'distribution.manifest.list.v2+json', DOCKER + 'distribution.manifest.v2+json',
                  DOCKER + 'container.image.v1+json', DOCKER + 'image.rootfs.diff.tar.gzip') if docker else
                 (OCI + 'index.v1+json', OCI + 'manifest.v1+json', OCI + 'config.v1+json', OCI + 'layer.v1.tar+gzip'))
        contents = [(tag + ' layer ' + str(n)).encode() * 50 for n in range(2)]
        layers = [dict(self.blob(gzip.compress(data, mtime=0)), mediaType=kinds[3]) for data in contents]
        diff_ids = diff_ids or ['sha256:' + airgap.digest(data) for data in contents]
        config = dict(self.blob(airgap.encode({'os': 'linux', 'architecture': arch,
                                               'rootfs': {'type': 'layers', 'diff_ids': diff_ids}})), mediaType=kinds[2])
        manifest = dict(self.blob(airgap.encode({'schemaVersion': 2, 'mediaType': kinds[1], 'config': config, 'layers': layers})),
                        mediaType=kinds[1], platform={'os': 'linux', 'architecture': arch})
        index = self.blob(airgap.encode({'schemaVersion': 2, 'mediaType': kinds[0], 'manifests': [manifest]}))
        self.rows.append(dict(index, mediaType=kinds[0], annotations={
            'io.containerd.image.name': 'docker.io/' + tag, 'org.opencontainers.image.ref.name': tag.split(':')[1]}))
        self.docker.append({'RepoTags': [tag], 'Config': self.name(config), 'Layers': [self.name(x) for x in layers]})

    @staticmethod
    def name(descriptor):
        return 'blobs/sha256/' + descriptor['digest'][7:]

    def replace(self, tag, **changes):
        """Rebuild one image consistently apart from `changes`, dropping the blobs only it used."""
        number = next(n for n, row in enumerate(self.docker) if row['RepoTags'] == [tag])
        entry, index = self.docker.pop(number), json.loads(self.blobs[self.rows.pop(number)['digest'][7:]])
        for path in (entry['Config'], *entry['Layers'], self.name(index['manifests'][0])):
            del self.blobs[path[13:]]
        self.blobs = {key: data for key, data in self.blobs.items() if data != airgap.encode(index)}
        self.add(tag, **changes)

    def members(self):
        files = {'blobs/sha256/' + key: data for key, data in self.blobs.items()}
        files['oci-layout'] = airgap.encode(self.layout)
        files['index.json'] = airgap.encode({'schemaVersion': 2, 'mediaType': OCI + 'index.v1+json', 'manifests': self.rows})
        files['manifest.json'] = airgap.encode(self.docker)
        return sorted(files.items())


def compress(members, *, links=()):
    buffer = io.BytesIO()
    with zstd.open(buffer, 'wb') as stream, tarfile.open(fileobj=stream, mode='w|') as archive:
        for name, data in members:
            entry = tarfile.TarInfo(name)
            entry.size = len(data)
            archive.addfile(entry, io.BytesIO(data))
        for name, target in links:
            entry = tarfile.TarInfo(name)
            entry.type, entry.linkname = tarfile.SYMTYPE, target
            archive.addfile(entry)
    return buffer.getvalue()


class SelectAirgapTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.assets = self.root / 'assets'
        self.assets.mkdir()
        self.enterContext(patch.dict(airgap.PINS))
        self.pins = {'version': airgap.VERSION, 'platforms': {}}

    def stock(self, arch, data):
        """Pin `data` as the published archive, so only its contents can be refused."""
        name = f'k3s-airgap-images-{arch}.tar.zst'
        (self.assets / name).write_bytes(data)
        airgap.PINS[arch] = airgap.digest(data)
        self.pins['platforms'][arch] = {'k3s-airgap': {'asset': name, 'bytes': len(data), 'sha256': airgap.digest(data)}}

    def record(self, arch, key):
        packed, report = airgap.derive(self.assets, self.pins, arch, prebound=SELECTIONS[key][0])
        proof = json.dumps(report, sort_keys=True, indent=2).encode() + b'\n'
        self.pins['platforms'][arch][key] = {
            'version': airgap.VERSION, 'upstreamSha256': airgap.PINS[arch], 'bytes': len(packed),
            'sha256': airgap.digest(packed), 'proofSha256': airgap.digest(proof)}

    def process(self, action, arch, key, out):
        return airgap.process(action, self.assets, self.pins, arch, out, prebound=SELECTIONS[key][0])

    def each(self):
        for arch in ('amd64', 'arm64'):
            for key in SELECTIONS:
                with self.subTest(arch=arch, selection=key):
                    yield arch, key, self.root / (arch + key)

    def test_both_selections_round_trip_and_keep_only_their_images(self):
        for arch, key, out in self.each():
            _, label, keep, disabled = SELECTIONS[key]
            stock = Archive(arch)
            self.stock(arch, compress(stock.members()))
            self.record(arch, key)
            report = self.process('build', arch, key, out)
            self.assertEqual(report, self.process('verify', arch, key, out))
            self.assertEqual({f'k3s-bridge-{label}-{arch}.tar.zst', f'k3s-bridge-{label}-{arch}.json'}, {p.name for p in out.iterdir()})
            self.assertEqual(disabled, report['requiresDisabled'])
            self.assertEqual(keep, report['retained'].keys())
            self.assertEqual(airgap.ALL - keep, {row['tag'] for row in report['omitted'].values()})
            files = airgap.unpack((out / f'k3s-bridge-{label}-{arch}.tar.zst').read_bytes())
            self.assertEqual(keep, {row['RepoTags'][0] for row in json.loads(files['manifest.json'])})
            # An index, manifest, config and two layers for each image, byte for byte from the stock archive.
            blobs = {name[13:]: data for name, data in files.items() if name.startswith('blobs/')}
            self.assertEqual(5 * len(keep), len(blobs))
            self.assertLessEqual(blobs.items(), stock.blobs.items())
            with self.assertRaisesRegex(ValueError, 'output already exists'):
                self.process('build', arch, key, out)

    def test_verify_refuses_any_changed_output(self):
        for arch, key, out in self.each():
            self.stock(arch, compress(Archive(arch).members()))
            self.record(arch, key)
            self.process('build', arch, key, out)
            for path in sorted(out.iterdir()):
                original = path.read_bytes()
                flipped = bytearray(original)
                flipped[len(flipped) // 2] ^= 1
                for data in (bytes(flipped), original[:-1], original + b'\n'):
                    path.write_bytes(data)
                    with self.assertRaisesRegex(ValueError, 'differs from pinned|invalid input file'):
                        self.process('verify', arch, key, out)
                path.write_bytes(original)
            self.process('verify', arch, key, out)

    def test_unreviewed_pins_leave_no_output(self):
        for arch, key, out in self.each():
            self.stock(arch, compress(Archive(arch).members()))
            self.record(arch, key)
            reviewed = copy.deepcopy(self.pins)
            for field in ('sha256', 'proofSha256', 'upstreamSha256', 'bytes', 'version'):
                self.pins['platforms'][arch][key][field] = 1 if field == 'bytes' else 'f' * 64
                with self.assertRaisesRegex(ValueError, 'unreviewed derived'):
                    self.process('build', arch, key, out)
                self.pins = copy.deepcopy(reviewed)
            stock = self.assets / f'k3s-airgap-images-{arch}.tar.zst'
            stock.write_bytes(stock.read_bytes()[:-1] + b'\0')
            with self.assertRaisesRegex(ValueError, 'upstream image checksum'):
                self.process('build', arch, key, out)
            self.assertFalse(out.exists())

    def test_the_command_says_why_it_refused(self):
        self.stock('amd64', compress(Archive('amd64').members()))
        self.record('amd64', 'localFour')
        pins, out = self.root / 'pins.json', self.root / 'out'
        pins.write_bytes(airgap.encode(self.pins))
        argv = ['select_airgap.py', 'build', '--arch', 'amd64', '--assets', str(self.assets), '--pins', str(pins), '--out', str(out)]
        with patch('sys.argv', argv), patch('sys.stdout', io.StringIO()):
            airgap.main()
            for reason in ('output already exists', 'upstream image checksum mismatch'):
                with patch('sys.stderr', io.StringIO()) as shown, self.assertRaises(SystemExit):
                    airgap.main()
                self.assertIn(reason, shown.getvalue())
                stock = self.assets / 'k3s-airgap-images-amd64.tar.zst'
                stock.write_bytes(stock.read_bytes()[:-1] + b'\0')

    def corrupted(self, arch):
        kept, dropped = 'rancher/mirrored-pause:3.10.2', 'rancher/klipper-lb:v0.4.18'
        for tag in (kept, dropped):
            stock = Archive(arch)
            stock.replace(tag, diff_ids=['sha256:' + 'a' * 64] * 2)
            yield 'diffID mismatch', compress(stock.members())
            stock = Archive(arch)
            stock.replace(tag, arch='s390x')
            yield 'absent platform', compress(stock.members())
            stock = Archive(arch)
            row = next(r for r in stock.docker if r['RepoTags'] == [tag])
            row['Layers'].reverse()
            yield 'catalogs disagree', compress(stock.members())
            stock = Archive(arch)
            del stock.blobs[row['Config'][13:]]
            yield 'missing or wrong-sized blob', compress(stock.members())
            stock = Archive(arch)
            key = row['Layers'][0][13:]
            stock.blobs[key] = stock.blobs[key][:-1] + b'\1'
            yield 'content digest mismatch', compress(stock.members())
            stock = Archive(arch)
            stock.rows = [r for r in stock.rows if r['annotations']['io.containerd.image.name'] != 'docker.io/' + tag]
            stock.docker = [r for r in stock.docker if r['RepoTags'] != [tag]]
            yield 'unexpected catalog size', compress(stock.members())
        stock = Archive(arch)
        stock.blob(b'orphan')
        yield 'orphan blobs', compress(stock.members())
        stock = Archive(arch)
        stock.rows[0]['annotations']['org.opencontainers.image.ref.name'] = 'latest'
        yield 'inconsistent OCI tag', compress(stock.members())
        stock = Archive(arch)
        stock.layout = {'imageLayoutVersion': '2.0.0'}
        yield 'wrong OCI image layout', compress(stock.members())
        members = Archive(arch).members()
        yield 'duplicate or excessive', compress([*members, members[0]])
        yield 'unexpected member', compress([*members, ('../escape', b'x')])
        yield 'non-regular', compress(members, links=[('blobs/sha256/' + 'b' * 64, '/etc/passwd')])
        yield 'missing archive catalogs', compress([m for m in members if m[0] != 'manifest.json'])

    def test_a_corrupt_stock_archive_is_refused_by_both_selections(self):
        for arch in ('amd64', 'arm64'):
            for number, (reason, data) in enumerate(self.corrupted(arch)):
                self.stock(arch, data)
                for key in SELECTIONS:
                    with self.subTest(arch=arch, case=number, reason=reason, selection=key), self.assertRaisesRegex(ValueError, reason):
                        airgap.derive(self.assets, self.pins, arch, prebound=SELECTIONS[key][0])

    def test_a_truncated_stock_archive_is_refused(self):
        data = compress(Archive('amd64').members())
        self.stock('amd64', data[:len(data) // 2])
        for key in SELECTIONS:
            with self.assertRaises((EOFError, zstd.ZstdError, tarfile.TarError)):
                airgap.derive(self.assets, self.pins, 'amd64', prebound=SELECTIONS[key][0])


if __name__ == '__main__':
    unittest.main()
