"""Targeted KVM check of the stock K3s host files, not an Orka or release qualification.

A complete K3s guest needs a reviewed kmx build that is not pinned yet. This check
puts the same K3s units, registry policy and listener filter the builder stages,
plus the pinned K3s release, on a disposable copy of the base reference guest."""
import argparse
import json
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from pathlib import Path
from typing import TYPE_CHECKING

if __package__ or TYPE_CHECKING:
    from .boot_test import FIRMWARE, FIXTURES, option_path, qemu_argv
    from .build import STATE_BYTES, encoded, rootfs_archive, run, stage_k3s_host
    from .infrastructure_test import network_evidence
    from .lock import file_hash, k3s_policy, require
    from .reference_host import runtime_exchange
    from .test_seed import write_seed
else:
    from boot_test import FIRMWARE, FIXTURES, option_path, qemu_argv
    from build import STATE_BYTES, encoded, rootfs_archive, run, stage_k3s_host
    from infrastructure_test import network_evidence
    from lock import file_hash, k3s_policy, require
    from reference_host import runtime_exchange
    from test_seed import write_seed

PORTS = {'apiServer': 6443, 'kubelet': 10250}
CHECK_PORT = 'ai.orka.bridge.k3s-check'
MODULES = ('lifecycle.py', 'lock.py', 'cache.py', 'versions.json', 'k3s_host.py', 'k3s-versions.json')
SECONDS = 1200


def pinned_assets(directory):
    """The published K3s files under their release names, checked against the image policy."""
    policy = k3s_policy()['platforms']['amd64']
    found = {}
    for name in ('k3s', 'k3s-airgap'):
        path = directory / policy[name]['asset']
        require(path.is_file() and not path.is_symlink() and path.stat().st_size == policy[name]['bytes']
                and file_hash(path) == policy[name]['sha256'], 'K3s asset differs from its pin: ' + path.name)
        found[name] = path
    return found


def overlay(out, assets):
    out.mkdir()
    hashes = stage_k3s_host(out)
    bundle, modules = out / 'opt/bridge/bundle', out / 'opt/bridge/guest'
    (bundle / 'k3s').mkdir(parents=True)
    (bundle / 'tools').mkdir()
    modules.mkdir(parents=True)
    shutil.copyfile(assets['k3s'], bundle / 'tools/k3s')
    (bundle / 'tools/k3s').chmod(0o755)
    shutil.copyfile(assets['k3s-airgap'], bundle / 'k3s' / assets['k3s-airgap'].name)
    # Only the engine selection; the check supplies no other image input.
    (bundle / 'inputs.json').write_bytes(encoded({'engine': 'k3s-host'}))
    (out / 'usr/local/bin').mkdir(parents=True)
    for name in ('k3s', 'kubectl'):
        (out / 'usr/local/bin' / name).symlink_to('/opt/bridge/bundle/tools/k3s')
    for name in MODULES:
        shutil.copyfile(Path(__file__).with_name(name), modules / name)
    shutil.copyfile(FIXTURES / 'k3s-check', out / 'usr/lib/bridge/k3s-check')
    (out / 'usr/lib/bridge/k3s-check').chmod(0o755)
    units = out / 'etc/systemd/system'
    shutil.copyfile(FIXTURES / 'k3s-check.service', units / 'k3s-check.service')
    # The real unit, running only the lifecycle's K3s start in place of the whole bootstrap.
    override = units / 'bridge-infrastructure.service.d/k3s-check.conf'
    override.parent.mkdir()
    override.write_text('[Service]\nExecStart=\nExecStart=/usr/lib/bridge/k3s-check start\n')
    wants = units / 'multi-user.target.wants'
    wants.mkdir()
    for name in ('bridge-infrastructure.service', 'k3s-check.service'):
        (wants / name).symlink_to('../' + name)
    return hashes


def answers(port, *, timeout=3):
    """Whether a TLS server behind the forwarded guest port completes a handshake."""
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.minimum_version = ssl.TLSVersion.TLSv1_2
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    try:
        with socket.create_connection(('127.0.0.1', port), timeout=timeout) as raw, context.wrap_socket(raw):
            return True
    except OSError:
        return False


def free_ports(count):
    listeners = [socket.create_server(('127.0.0.1', 0)) for _ in range(count)]
    try:
        return [listener.getsockname()[1] for listener in listeners]
    finally:
        for listener in listeners:
            listener.close()


class Steps:
    """The guest reports each step on its check port and waits there for the host to go on."""

    def __init__(self, channel):
        self.channel = channel
        self.reader = channel.makefile('rb')

    def wait(self, expected):
        value = json.loads(self.reader.readline(65536) or b'null')
        require(isinstance(value, dict), 'guest check ended before ' + expected)
        require(value.get('step') == expected, 'guest check: ' + str(value.get('error', value)))
        return value

    def go(self):
        self.channel.sendall(b'go\n')


def connect(path, process, deadline):
    while True:
        channel = socket.socket(socket.AF_UNIX)
        try:
            channel.connect(str(path))
            channel.settimeout(max(1, deadline - time.monotonic()))
            return channel
        except (FileNotFoundError, ConnectionRefusedError):
            channel.close()
            require(process.poll() is None and time.monotonic() < deadline, 'guest channel unavailable')
            time.sleep(0.05)


def observe(steps, forwarded, readiness, *, probe=answers):
    """Drive the guest through each step, judging what only the host can see."""
    result = {}
    result['running'] = steps.wait('running')
    require(readiness() == {'phase': 'infrastructure-ready', 'service': 'ready'}, 'running K3s not reported ready')
    result['filtered'] = {name: probe(port) for name, port in forwarded.items()}
    require(not any(result['filtered'].values()), 'K3s listener reachable from outside the guest')
    steps.go()
    # Without the filter the same probes must connect; otherwise the refusal above proves nothing.
    steps.wait('unfiltered')
    result['unfiltered'] = {name: probe(port) for name, port in forwarded.items()}
    require(all(result['unfiltered'].values()), 'listener probe has no positive control')
    steps.go()
    result['restarted'] = steps.wait('restarted')
    require(readiness()['service'] == 'ready', 'restarted K3s not reported ready')
    result['refiltered'] = {name: probe(port) for name, port in forwarded.items()}
    require(not any(result['refiltered'].values()), 'restart did not restore the listener filter')
    steps.go()
    result['failed'] = steps.wait('failed')
    require(readiness()['service'] == 'failed', 'stopped K3s still reported ready')
    return result


def check_registry_traffic(traffic, images):
    """No pull may leave the guest: neither a lookup of a registry's name nor a packet to an outside address."""
    require(isinstance(images, dict) and len(images) == 5, 'missing-image pulls not recorded')
    hosts = {image.split('/', 1)[0].rsplit(':', 1)[0] for image in images}
    looked_up = sorted(query for query in traffic['dnsQueries']
                       if any(query == host or query.endswith('.' + host) or query.startswith(host + '.') for host in hosts))
    require(not looked_up and not traffic['externalIpv4Packets'] and not traffic['externalIpv6Packets'],
            'K3s attempted external traffic: ' + json.dumps(traffic))


def check(image, k3s, out):
    require(Path('/dev/kvm').exists(), 'KVM is required')
    require(not out.exists() and not out.is_symlink(), 'output must not already exist')
    build = json.loads(image.with_name('build.json').read_bytes())
    require(build.get('architecture') == 'amd64' and build.get('sha256') == file_hash(image), 'factory hash mismatch')
    assets = pinned_assets(k3s)
    out.mkdir()
    run(['qemu-img', 'create', '-f', 'qcow2', '-F', 'qcow2', '-b', image, out / 'os.qcow2'])
    with tempfile.TemporaryDirectory(prefix='bridge-k3s-check-') as temp:
        hashes = overlay(Path(temp) / 'rootfs', assets)
        rootfs_archive(Path(temp) / 'rootfs', Path(temp) / 'rootfs.tar')
        run(['guestfish', '-a', out / 'os.qcow2', '-i', 'tar-in', Path(temp) / 'rootfs.tar', '/'])
    run(['qemu-img', 'create', '-f', 'qcow2', out / 'state.qcow2', str(STATE_BYTES)])
    shutil.copyfile(FIRMWARE / 'OVMF_VARS_4M.fd', out / 'efi.fd')
    installation = str(uuid.uuid4())
    write_seed(out / 'seed.iso', installation, 'new')
    boot = {'installationId': installation, 'generation': 1, 'bootNonce': str(uuid.uuid4()), 'stateCreation': 'new',
            'stateFsUuid': installation, 'stateBytes': STATE_BYTES, 'hostUtc': int(time.time())}
    forwarded = dict(zip(PORTS, free_ports(len(PORTS)), strict=True))
    argv = qemu_argv(out, installation, True)
    # The product's NAT networks give the guest a default route and resolver, and K3s picks its address by that
    # route. Leave both in place so an attempted pull shows in the capture; run this without host networking.
    network = argv.index('user,id=net,restrict=on')
    argv[network] = 'user,id=net' + ''.join(',hostfwd=tcp:127.0.0.1:%d-:%d' % (forwarded[name], PORTS[name]) for name in PORTS)
    argv += ['-chardev', 'socket,id=check,path=' + option_path(out / 'check.sock') + ',server=on,wait=off',
             '-device', 'virtserialport,chardev=check,name=' + CHECK_PORT,
             '-object', 'filter-dump,id=trace,netdev=net,file=' + option_path(out / 'network.pcap')]
    observed = {}
    deadline = time.monotonic() + SECONDS
    with (out / 'qemu.log').open('w') as log, subprocess.Popen(argv, stdout=log, stderr=log) as process:
        watchdog = threading.Timer(SECONDS, process.kill)
        watchdog.start()
        try:
            with connect(out / 'check.sock', process, deadline) as checks, connect(out / 'control.sock', process, deadline) as control:
                runtime_exchange(control, boot, during=lambda readiness: observed.update(observe(Steps(checks), forwarded, readiness)))
                require(observed, 'guest refused its boot descriptor')
                require(process.wait(timeout=120) == 0, 'QEMU check VM failed')
        finally:
            watchdog.cancel()
            if process.poll() is None:
                process.kill()
                process.wait()
    traffic = network_evidence(out / 'network.pcap')
    traffic['qemuRestrictedUserNet'] = False
    check_registry_traffic(traffic, observed['running']['refusedPulls'])
    result = {'schemaVersion': 'bridge-guest-k3s-check/v1', 'qualificationOnly': True, 'publicationReady': False,
              'baseSha256': build['sha256'], 'k3sVersion': k3s_policy()['version'], 'files': hashes,
              'observed': observed, 'network': traffic}
    (out / 'k3s.json').write_bytes(encoded(result) + b'\n')
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--image', type=Path, required=True, help='base reference guest built by build.py')
    parser.add_argument('--k3s', type=Path, required=True, help='directory holding the two pinned K3s release files')
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    try:
        check(args.image.resolve(), args.k3s.resolve(), args.out.absolute())
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        print('guest k3s: ' + str(error) + '\n' + (getattr(error, 'stderr', '') or ''), file=sys.stderr)
        return 2
    return 0


if __name__ == '__main__':
    sys.exit(main())
