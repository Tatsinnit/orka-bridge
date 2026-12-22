"""Derive or verify a reduced K3s archive for a fixed local Bridge profile."""
import argparse
from compression import zstd
import gzip
import hashlib
import io
import json
from pathlib import Path
import re
import tarfile
import tempfile

VERSION = 'v1.35.11+k3s1'
PINS = {
    'amd64': 'a6b64d13f6fefd1d8580bf8e287771d46c96136031190982d13ba44aada0634d',
    'arm64': 'c0ddd11f4fca0dfa9962597f5501abb6569c1ebb4bc779fb8abf3e109b4e4dac',
}
KEEP = {
    'rancher/local-path-provisioner:v0.0.37',
    'rancher/mirrored-coredns-coredns:1.15.0',
    'rancher/mirrored-library-busybox:1.38.0',
    'rancher/mirrored-pause:3.10.2',
}
DROP = {
    'helm-controller': 'rancher/klipper-helm:v0.14.0-build20261106',
    'traefik': 'rancher/mirrored-library-traefik:3.7.19',
    'servicelb': 'rancher/klipper-lb:v0.4.18',
    'metrics-server': 'rancher/mirrored-metrics-server:v0.9.1',
}
ALL = KEEP | set(DROP.values())
CATALOGS = ('index.json', 'manifest.json', 'oci-layout')
OCI = 'application/vnd.oci.image.'
DOCKER = 'application/vnd.docker.'
INDEX_TYPES = {OCI + 'index.v1+json', DOCKER + 'distribution.manifest.list.v2+json'}
MANIFEST_TYPES = {OCI + 'manifest.v1+json', DOCKER + 'distribution.manifest.v2+json'}
CONFIG_TYPES = {OCI + 'config.v1+json', DOCKER + 'container.image.v1+json'}
LAYER_TYPES = {OCI + 'layer.v1.tar+gzip', DOCKER + 'image.rootfs.diff.tar.gzip'}
LIMIT = 256 * 1024 ** 2
LEVEL = 3


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def unique(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), 'duplicate JSON key')
    return result


def parse(raw):
    require(len(raw) <= 1024 ** 2, 'oversized metadata')
    return json.loads(raw, object_pairs_hook=unique)


def encode(data):
    return json.dumps(data, sort_keys=True, separators=(',', ':')).encode()


def read_regular(path, limit):
    require(path.is_file() and not path.is_symlink() and path.stat().st_size <= limit, 'invalid input file')
    with path.open('rb') as stream:
        data = stream.read(limit + 1)
    require(len(data) <= limit, 'oversized input file')
    return data


def source(assets, pins, arch):
    require(arch in PINS and pins['version'] == VERSION, 'unreviewed K3s version or architecture')
    pin = pins['platforms'][arch]['k3s-airgap']
    name = f'k3s-airgap-images-{arch}.tar.zst'
    require(pin['asset'] == name and pin['sha256'] == PINS[arch], 'unreviewed upstream image pin')
    data = read_regular(assets / name, LIMIT)
    require(len(data) == pin['bytes'] and digest(data) == pin['sha256'], 'upstream image checksum mismatch')
    return data


def unpack(data):
    files = {}
    seen = set()
    size = 0
    with zstd.open(io.BytesIO(data), 'rb') as stream, tarfile.open(fileobj=stream, mode='r|') as archive:
        for item in archive:
            name = item.name
            require(name not in seen and len(seen) < 128, 'duplicate or excessive tar entries')
            seen.add(name)
            if item.isdir():
                require(name in ('blobs', 'blobs/sha256') and item.size == 0, 'unexpected directory')
                continue
            require(item.isreg() and not item.issparse() and item.size > 0, 'non-regular or empty member')
            blob = re.fullmatch(r'blobs/sha256/([0-9a-f]{64})', name)
            require(blob or name in CATALOGS, 'unexpected member')
            size += item.size
            require(size <= LIMIT, 'unpacked archive too large')
            content = archive.extractfile(item).read()
            require(len(content) == item.size, 'truncated member')
            if blob:
                require(digest(content) == blob[1], 'content digest mismatch')
            files[name] = content
    require(set(CATALOGS) <= files.keys(), 'missing archive catalogs')
    return files


def checked(files, descriptor, allowed):
    require(descriptor['mediaType'] in allowed, 'unsupported descriptor')
    ref = descriptor['digest']
    require(re.fullmatch(r'sha256:[0-9a-f]{64}', ref), 'invalid descriptor digest')
    key = 'blobs/sha256/' + ref[7:]
    require(key in files and len(files[key]) == descriptor['size'], 'missing or wrong-sized blob')
    return key


def diff_id(layer):
    h = hashlib.sha256()
    count = 0
    with gzip.GzipFile(fileobj=io.BytesIO(layer)) as stream:
        while chunk := stream.read(1024 ** 2):
            count += len(chunk)
            require(count <= 2 * LIMIT, 'oversized decoded layer')
            h.update(chunk)
    return 'sha256:' + h.hexdigest()


def image(files, row, arch):
    index_path = checked(files, row, INDEX_TYPES)
    index = parse(files[index_path])
    require(index['schemaVersion'] == 2 and index['mediaType'] == row['mediaType'], 'invalid platform index')
    variants = [m for m in index['manifests'] if m['platform']['os'] == 'linux' and m['platform']['architecture'] == arch]
    require(len(variants) == 1, 'ambiguous or absent platform')
    platform = variants[0]
    require(platform['platform'].get('variant') in ((None, 'v8') if arch == 'arm64' else (None,)), 'wrong CPU variant')
    manifest_path = checked(files, platform, MANIFEST_TYPES)
    manifest = parse(files[manifest_path])
    require(manifest['schemaVersion'] == 2 and manifest['mediaType'] == platform['mediaType'], 'invalid manifest')
    config_path = checked(files, manifest['config'], CONFIG_TYPES)
    config = parse(files[config_path])
    require(config['os'] == 'linux' and config['architecture'] == arch, 'wrong config platform')
    rootfs = config['rootfs']
    require(rootfs['type'] == 'layers' and len(rootfs['diff_ids']) == len(manifest['layers']) > 0, 'wrong layer count')
    paths, layers = [], []
    for desc, expected in zip(manifest['layers'], rootfs['diff_ids'], strict=True):
        path = checked(files, desc, LAYER_TYPES)
        require(diff_id(files[path]) == expected, 'uncompressed diffID mismatch')
        paths.append(path)
        layers.append({'digest': desc['digest'], 'bytes': desc['size'], 'diffID': expected})
    proof = {
        'indexDigest': row['digest'], 'manifestDigest': platform['digest'],
        'configDigest': manifest['config']['digest'], 'layers': layers,
    }
    return {index_path, manifest_path, config_path, *paths}, config_path, paths, proof


def inspect(files, arch, expected, keep=KEEP):
    require(parse(files['oci-layout']) == {'imageLayoutVersion': '1.0.0'}, 'wrong OCI image layout')
    index = parse(files['index.json'])
    require(index['schemaVersion'] == 2 and index['mediaType'] in INDEX_TYPES, 'wrong root index')
    docker = parse(files['manifest.json'])
    require(len(docker) == len(index['manifests']) == len(expected), 'unexpected catalog size')
    images = {}
    used = set(CATALOGS)
    selected = {'oci-layout': files['oci-layout']}
    kept_index, kept_docker = [], []
    for row in index['manifests']:
        ref = row['annotations']['io.containerd.image.name']
        tag = ref.removeprefix('docker.io/')
        require(ref == 'docker.io/' + tag and tag in expected and tag not in images, 'unapproved or duplicate image')
        require(row['annotations']['org.opencontainers.image.ref.name'] == tag.split(':')[1], 'inconsistent OCI tag')
        paths, config, layers, proof = image(files, row, arch)
        matches = [r for r in docker if r['RepoTags'] == [tag]]
        require(len(matches) == 1 and matches[0]['Config'] == config and matches[0]['Layers'] == layers,
                'Docker and OCI catalogs disagree')
        images[tag] = proof
        used.update(paths)
        if tag in keep:
            kept_index.append(row)
            kept_docker.append(matches[0])
            selected.update((p, files[p]) for p in paths)
    require(used == files.keys() and images.keys() == expected, 'orphan blobs or missing images')
    selected['index.json'] = encode(dict(index, manifests=kept_index))
    selected['manifest.json'] = encode(kept_docker)
    return selected, images


def pack(files):
    buffer = io.BytesIO()
    with zstd.open(buffer, 'wb', level=LEVEL) as stream, tarfile.open(fileobj=stream, mode='w|', format=tarfile.USTAR_FORMAT) as archive:
        for name in ('blobs', 'blobs/sha256'):
            entry = tarfile.TarInfo(name)
            entry.type = tarfile.DIRTYPE
            entry.mode = 0o755
            archive.addfile(entry)
        for name in sorted(files):
            entry = tarfile.TarInfo(name)
            entry.size = len(files[name])
            entry.mode = 0o644
            archive.addfile(entry, io.BytesIO(files[name]))
    return buffer.getvalue()


def derive(assets, pins, arch, *, prebound=False):
    dropped = dict(DROP)
    if prebound:
        dropped['local-storage'] = 'rancher/local-path-provisioner:v0.0.37'
    keep = ALL - set(dropped.values())
    stock = source(assets, pins, arch)
    source_info = {'sha256': digest(stock), 'bytes': len(stock)}
    files = unpack(stock)
    del stock
    selected, all_images = inspect(files, arch, ALL, keep)
    source_info['blobCount'] = len(files) - len(CATALOGS)
    del files
    packed = pack(selected)
    roundtrip = unpack(packed)
    require(roundtrip == selected, 'candidate tar round-trip mismatch')
    _, images = inspect(roundtrip, arch, keep, keep)
    require(images == {k: all_images[k] for k in keep}, 'candidate changes retained descriptors')
    report = {
        'schemaVersion': 'k3s-archive-selection/v1',
        'version': VERSION,
        'platform': {'os': 'linux', 'architecture': arch},
        'requiresDisabled': sorted(dropped),
        'retained': images,
        'omitted': {name: {'tag': tag, 'indexDigest': all_images[tag]['indexDigest'],
                           'manifestDigest': all_images[tag]['manifestDigest']} for name, tag in dropped.items()},
        'upstream': source_info,
        'candidate': {
            'bytes': len(packed), 'sha256': digest(packed), 'blobCount': len(selected) - len(CATALOGS),
            'catalogSha256': {name: digest(selected[name]) for name in CATALOGS},
        },
        'archiveBytesSaved': source_info['bytes'] - len(packed),
        'serialization': {'tar': 'ustar', 'zstd': zstd.zstd_version, 'level': LEVEL},
        'publicationReady': False,
    }
    return packed, report


def process(action, assets, pins, arch, out, *, prebound=False):
    require(action in ('build', 'verify'), 'unknown action')
    packed, report = derive(assets, pins, arch, prebound=prebound)
    name = f'k3s-bridge-three-{arch}' if prebound else f'k3s-bridge-four-{arch}'
    payload = {name + '.tar.zst': packed, name + '.json': json.dumps(report, sort_keys=True, indent=2).encode() + b'\n'}
    record = pins['platforms'][arch]['localThree' if prebound else 'localFour']
    require(record['upstreamSha256'] == PINS[arch] and record['version'] == VERSION
            and record['bytes'] == len(packed) and record['sha256'] == digest(packed)
            and record['proofSha256'] == digest(payload[name + '.json']), 'unreviewed derived payload or proof')
    if action == 'build':
        out.mkdir(parents=True, exist_ok=True)
        require(not out.is_symlink() and out.resolve() != assets.resolve(), 'unsafe output directory')
        require(all(not (out / key).exists() and not (out / key).is_symlink() for key in payload), 'output already exists')
        with tempfile.TemporaryDirectory(dir=out) as scratch:
            for key, data in payload.items():
                (Path(scratch) / key).write_bytes(data)
            for key in payload:
                (out / key).hardlink_to(Path(scratch) / key)
    for key, data in payload.items():
        require(read_regular(out / key, len(data)) == data, 'candidate or proof differs from pinned derivation')
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('action', choices=('build', 'verify'))
    parser.add_argument('--assets', type=Path, required=True)
    parser.add_argument('--pins', type=Path, required=True)
    parser.add_argument('--arch', choices=sorted(PINS), required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--prebound', action='store_true')
    args = parser.parse_args()
    try:
        pins = parse(read_regular(args.pins, 1024 ** 2))
        result = process(args.action, args.assets, pins, args.arch, args.out, prebound=args.prebound)
    except (OSError, KeyError, TypeError, ValueError, EOFError, zstd.ZstdError, tarfile.TarError) as error:
        parser.exit(1, f'failed to {args.action} archive ({type(error).__name__}): {error}\n')
    print(args.arch, result['upstream']['bytes'], result['candidate']['bytes'], result['candidate']['sha256'])


if __name__ == '__main__':
    main()
