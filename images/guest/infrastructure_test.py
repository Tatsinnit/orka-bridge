"""Fixed Linux reference cases; all test state stays private and disposable."""
import hashlib
import ipaddress
import json
import struct
import uuid
from typing import TYPE_CHECKING

if __package__ or TYPE_CHECKING:
    from .boot_test import boot_case, parse_result
    from .build import encoded, image_info
    from .lock import file_hash, guest_engine, load_lock, matches, require
else:
    from boot_test import boot_case, parse_result
    from build import encoded, image_info
    from lock import file_hash, guest_engine, load_lock, matches, require


def network_evidence(path):
    packets = external_tcp = external_ipv4 = external_ipv6 = 0
    queries = set()
    with path.open('rb') as stream:
        header = stream.read(24)
        require(len(header) == 24 and header[:4] in (b'\xd4\xc3\xb2\xa1', b'\xa1\xb2\xc3\xd4'), 'invalid pcap header')
        endian = '<' if header[:4] == b'\xd4\xc3\xb2\xa1' else '>'
        require(struct.unpack(endian + 'I', header[20:24])[0] == 1, 'expected Ethernet capture')
        while record := stream.read(16):
            require(len(record) == 16, 'truncated capture')
            size = struct.unpack(endian + 'IIII', record)[2]
            require(size <= 65535, 'oversized packet')
            frame = stream.read(size)
            require(len(frame) == size, 'truncated packet')
            packets += 1
            if len(frame) >= 54 and frame[12:14] == b'\x86\xdd':
                # Router and neighbor discovery stay on the link; anything else leaves the guest network.
                target = ipaddress.ip_address(frame[38:54])
                if not (target.is_multicast or target.is_link_local or target.is_site_local or target.is_unspecified):
                    external_ipv6 += 1
                continue
            if len(frame) < 34 or frame[12:14] != b'\x08\x00':
                continue
            ihl = (frame[14] & 15) * 4
            destination = ipaddress.ip_address(frame[30:34])
            if (destination not in ipaddress.ip_network('10.0.2.0/24') and not destination.is_multicast
                    and not destination.is_link_local and destination != ipaddress.ip_address('255.255.255.255')):
                external_ipv4 += 1
            if frame[23] == 6 and destination != ipaddress.ip_address('10.0.2.15') and not destination.is_multicast:
                external_tcp += 1
            udp = 14 + ihl
            if frame[23] == 17 and len(frame) > udp + 20 and frame[udp + 2:udp + 4] == b'\x00\x35':
                labels, offset = [], udp + 20
                while offset < len(frame) and 0 < frame[offset] < 64:
                    length = frame[offset]
                    offset += 1
                    labels.append(frame[offset:offset + length].decode('ascii', errors='replace'))
                    offset += length
                # CoreDNS looks up two random numbers at startup to detect forwarding loops; that is not a real name.
                if labels and not (len(labels) == 2 and all(label.isdecimal() for label in labels)):
                    queries.add('.'.join(labels))
    return {'captureSha256': file_hash(path), 'packets': packets, 'externalIpv4TcpPackets': external_tcp, 'externalIpv4Packets': external_ipv4, 'externalIpv6Packets': external_ipv6, 'dnsQueries': sorted(queries), 'qemuRestrictedUserNet': True}


K3S_DIGESTS = ('snapshotDataSha256', 'server-ca.crt', 'client-ca.crt', 'request-header-ca.crt', 'jwksSha256')


def check_result(engine, result, phase):
    require(engine in ('kind', 'k3s-host') and isinstance(result, dict) and result.get('engine', 'kind') == engine
            and result.get('phase') == phase, 'infrastructure engine or phase mismatch')
    if engine != 'k3s-host':
        return
    interrupted = phase == 'cluster-ready'
    proof = result if interrupted else result.get('fingerprints', {})
    require(isinstance(proof, dict), 'invalid K3s proof')
    ids = proof.get('nodeIds')
    require(isinstance(ids, list) and len(ids) == 1 and matches(ids[0], r'[0-9a-f]{64}'), 'K3s node identity missing')
    if interrupted:
        require(result.get('importInterrupted') is True, 'K3s import not interrupted')
        return
    require(result.get('schemaVersion') == 'bridge-infrastructure-test/v1'
            and all(result.get(k) is True for k in ('noProvider', 'workerFlagsVerified', 'orkaServing')),
            'K3s runtime evidence missing')
    require(all(matches(proof.get(k), r'[0-9a-f]{64}') for k in K3S_DIGESTS)
            and all(matches(proof.get(k), r'[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}')
                    for k in ('nodeUID', 'namespaceUID', 'snapshotUID')), 'K3s fingerprint evidence missing')


def check_tasks(result, fixture, lock):
    tasks = result.get('tasks', {})
    require(isinstance(tasks, dict) and fixture is not None and tasks.get('schemaVersion') == 'bridge-task-fixture/v1'
            and tasks.get('fixtureSha256') == file_hash(fixture), 'K3s task fixture mismatch')
    rows = tasks.get('tasks', [])
    require(isinstance(rows, list) and all(isinstance(t, dict) for t in rows)
            and [t.get('name') for t in rows] == ['fixture-ai', 'fixture-session', 'fixture-workspace']
            and all(t.get('phase') == 'Succeeded' and t.get('uid') and t.get('jobUID') and t.get('podUID')
                    for t in rows), 'K3s task completion evidence missing')
    digests = {c['name']: {c['manifestDigest'], c['configDigest']} for c in lock['components']}

    def verify(status, component):
        require(isinstance(status, dict) and isinstance(status.get('imageID'), str)
                and status['imageID'].rsplit('@', 1)[-1].removeprefix('containerd://') in digests[component]
                and type(status.get('exitCode')) is int and status['exitCode'] == 0, 'K3s task image or exit mismatch')

    for row in rows:
        verify(row.get('worker'), 'session-loader' if row['name'] == 'fixture-workspace' else 'ai-worker')
    for row, name, component in ((rows[1], 'fetch-session', 'session-loader'), (rows[2], 'prepare-workspace', 'general-worker')):
        inits = row.get('initContainers')
        require(isinstance(inits, list) and len(inits) == 1 and isinstance(inits[0], dict)
                and inits[0].get('name') == name, 'K3s init container evidence missing')
        verify(inits[0], component)


def infrastructure(image, lock_path, out, case_name, fixture=None, from_receipt=None):
    require(case_name != 'interrupted' or from_receipt is None, 'interrupted case requires exclusively new state')
    lock = load_lock(lock_path)
    engine = guest_engine(lock)
    if engine == 'k3s-host' and case_name == 'offline-tasks':
        require(fixture is not None and fixture.is_file() and not fixture.is_symlink(), 'K3s task fixture required')
    build = json.loads(image.with_name('build.json').read_bytes())
    require(build['sha256'] == file_hash(image) and build['inputSha256'] == hashlib.sha256(encoded(lock)).hexdigest(), 'factory input mismatch')
    require(image_info(image)['virtual-size'] == 16 * 1024**3 and lock['architecture'] == 'amd64', 'unsupported reference disk')
    require(not out.exists(), 'output already exists')
    prior = json.loads(from_receipt.read_bytes()) if from_receipt is not None else None
    if prior is not None:
        result = prior.get('new', {}).get('result', {})
        fingerprints = result.get('fingerprints', {})
        required = {'nodeUID', 'namespaceUID', 'snapshotUID', 'snapshotDataSha256', 'nodeIds'}
        if engine == 'kind':
            required.update(('/etc/kubernetes/pki/ca.crt', '/etc/kubernetes/pki/sa.pub', '/etc/kubernetes/pki/etcd/ca.crt'))
        require(prior.get('schemaVersion') == 'bridge-guest-infrastructure/v1' and prior.get('case') in ('infrastructure', 'restart') and result.get('phase') == 'infrastructure-ready' and isinstance(fingerprints, dict) and required <= fingerprints.keys(), 'completed infrastructure identity evidence required')
        check_result(engine, result, 'infrastructure-ready')
        require(prior['build']['inputSha256'] == build['inputSha256'] and prior['build']['contract'] == build['contract'], 'prior software/disk contract mismatch')
    out.mkdir()
    installation = prior['new']['bootDescriptor']['installationId'] if prior else str(uuid.uuid4())
    existing = from_receipt.parent / 'new/state.qcow2' if from_receipt is not None else None
    first = boot_case(image, out / 'new', installation, 'existing' if prior else 'new', existing, case_name=case_name, fixture=fixture, engine=engine)
    first['network'] = network_evidence(out / 'new/network.pcap')
    require(first['network']['externalIpv4TcpPackets'] == 0, 'external HTTP traffic attempted')
    require(first['network']['externalIpv4Packets'] == 0 and first['network']['externalIpv6Packets'] == 0, 'external network traffic attempted')
    require(not first['network']['dnsQueries'], 'external DNS traffic attempted')
    serial = first.pop('serial')
    base = parse_result(serial, installation, engine)
    lines = [line[len('BRIDGE_INFRA '):] for line in serial.splitlines() if line.startswith('BRIDGE_INFRA ')]
    require(len(lines) == 1, 'infrastructure result missing')
    result = json.loads(lines[0])
    expected_phase = 'cluster-ready' if case_name == 'interrupted' else 'infrastructure-ready'
    require(result['phase'] == expected_phase and len(first['runtimeFrames']) == 6, 'infrastructure handoff incomplete')
    require(expected_phase != 'infrastructure-ready' or result.get('orkaServing') is True, 'Orka not serving at infrastructure-ready')
    check_result(engine, result, expected_phase)
    if engine == 'k3s-host' and case_name == 'offline-tasks':
        check_tasks(result, fixture, lock)
    if prior is not None:
        require(result['fingerprints'] == prior['new']['result']['fingerprints'], 'persistent identities changed')
    record = {'schemaVersion': 'bridge-guest-infrastructure/v1', 'case': case_name, 'backend': 'qemu-kvm', 'publicationReady': False,
              'build': build, 'new': {**first, 'baseResult': base, 'result': result}}
    if case_name in ('infrastructure', 'restart', 'interrupted'):
        second_id = installation if case_name != 'infrastructure' else str(uuid.uuid4())
        second = boot_case(image, out / 'second', second_id, 'new' if case_name == 'infrastructure' else 'existing',
                           None if case_name == 'infrastructure' else out / 'new/state.qcow2',
                           case_name='interrupted' if case_name == 'interrupted' else 'infrastructure',
                           engine=engine, prior=out / 'new/state.qcow2' if case_name == 'infrastructure' else None)
        second['network'] = network_evidence(out / 'second/network.pcap')
        require(second['network']['externalIpv4TcpPackets'] == 0, 'external HTTP traffic attempted')
        require(second['network']['externalIpv4Packets'] == 0 and second['network']['externalIpv6Packets'] == 0, 'external network traffic attempted')
        require(not second['network']['dnsQueries'], 'external DNS traffic attempted')
        serial = second.pop('serial')
        second['baseResult'] = parse_result(serial, second_id, engine)
        lines = [line[len('BRIDGE_INFRA '):] for line in serial.splitlines() if line.startswith('BRIDGE_INFRA ')]
        require(len(lines) == 1 and len(second['runtimeFrames']) == 6, 'second boot proof missing')
        second['result'] = json.loads(lines[0])
        require(second['result'].get('orkaServing') is True, 'Orka not serving at infrastructure-ready')
        check_result(engine, second['result'], 'cache-verified' if case_name == 'interrupted' else 'infrastructure-ready')
        if case_name == 'infrastructure':
            require(second['result'].get('priorCredentialsRejectedOnReachableTarget') is True, 'cross-install auth not proven')
            distinct = ('/etc/kubernetes/pki/ca.crt',) if engine == 'kind' else K3S_DIGESTS[1:]
            require(all(second['result']['fingerprints'][key] != result['fingerprints'][key] for key in distinct),
                    'cluster identity was cloned')
        elif case_name == 'restart':
            require(second['result']['fingerprints'] == result['fingerprints'], 'restart changed persistent identity')
        else:
            if engine == 'k3s-host':
                require(second['result']['fingerprints']['nodeIds'] == result['nodeIds'], 'K3s recovery replaced the node')
            require(second['result'].get('partialInstallRefused') is True and second['result'].get('identityPreserved') is True, 'partial install refusal not proven')
        record['second'] = second
    (out / 'boot.json').write_bytes(encoded(record) + b'\n')
    return record
