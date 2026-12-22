import json
import os
import socket
import subprocess
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

from guest import build, k3s_boot_test, reference_host

PULLS = {name: 'refused' for name in ('docker.io/library/x:1', 'ghcr.io/x/y:1', 'registry.k8s.io/x:1',
                                      'mcr.microsoft.com/x:1', '203.0.113.1:5000/x:1')}
TRAFFIC = {'dnsQueries': ['0.debian.pool.ntp.org'], 'externalIpv4Packets': 0, 'externalIpv6Packets': 0}


class Guest:
    """The guest side of the check port, with what the host would observe at each step."""

    def __init__(self, *, services=('ready', 'ready', 'failed'), exposed=((), ('all',), ()), steps=('running', 'unfiltered', 'restarted', 'failed')):
        self.services, self.exposed, self.steps = iter(services), iter(exposed), steps
        self.open = ()
        self.answered = []

    def wait(self, expected):
        assert expected == self.steps[len(self.answered)]
        self.answered.append(expected)
        if expected != 'failed':
            self.open = next(self.exposed)
        return {'step': expected, 'refusedPulls': PULLS}

    def go(self):
        pass

    def readiness(self):
        return {'phase': 'infrastructure-ready', 'service': next(self.services)}

    def run(self):
        return k3s_boot_test.observe(self, {'apiServer': 1, 'kubelet': 2}, self.readiness, probe=lambda port: 'all' in self.open or port in self.open)


class K3sBootTests(unittest.TestCase):
    def test_host_files_close_registries_and_listeners_before_k3s_starts(self):
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp) / 'rootfs'
            out.mkdir()
            hashes = build.stage_k3s_host(out)
            self.assertEqual(set(hashes), set(build.K3S_ROOTFS_FILES))
            unit = (out / 'etc/systemd/system/bridge-k3s.service').read_text().splitlines()
            listeners = out / 'usr/lib/bridge/k3s-listeners'
            self.assertTrue(os.access(listeners, os.X_OK))
            self.assertLess(unit.index('ExecStartPre=/usr/lib/bridge/k3s-listeners'), next(i for i, line in enumerate(unit) if line.startswith('ExecStart=')))
            for line in ('Restart=on-failure', 'StartLimitBurst=3', 'StartLimitIntervalSec=600'):
                self.assertIn(line, unit)
            # The policy file does nothing for the default endpoint without this flag.
            self.assertTrue(any('--disable-default-registry-endpoint' in line for line in unit))
            policy = [line for line in (out / 'etc/rancher/k3s/registries.yaml').read_text().splitlines() if not line.startswith('#')]
            self.assertEqual(policy, ['mirrors:', '  "*":', '    endpoint:', '      - "https://127.0.0.1:1"'])

    def test_every_k3s_unit_differs_from_the_stock_one_only_in_its_command(self):
        rootfs = Path(build.__file__).with_name('rootfs')
        def fixed(name):
            return [line for line in (rootfs / name).read_text().splitlines() if not line.startswith('ExecStart=')]
        for name in ('bridge-k3s-four.service', 'bridge-k3s-prebound.service'):
            self.assertEqual(fixed('bridge-k3s.service'), fixed(name))
            self.assertIn('--disable-default-registry-endpoint', (rootfs / name).read_text())

    def listeners(self, root, *, hooked=False, failing=''):
        log = root / 'log'
        log.unlink(missing_ok=True)
        for name in ('iptables', 'ip6tables', 'iptables-restore', 'ip6tables-restore'):
            tool = root / name
            body = 'cat >> "$LOG"\n' if name.endswith('restore') else 'case "$*" in *" -C "*) exit %d;; esac\n' % (0 if hooked else 1)
            tool.write_text('#!/bin/sh\necho "%s $*" >> "$LOG"\n' % name + ('exit 1\n' if name == failing else body))
            tool.chmod(0o755)
        script = Path(build.__file__).with_name('rootfs') / 'k3s-listeners'
        result = subprocess.run(['sh', str(script)], env={'PATH': str(root) + ':/usr/bin:/bin', 'LOG': str(log)}, capture_output=True, check=False)
        return result.returncode, log.read_text().splitlines()

    def test_listener_filter_drops_by_default_for_both_families_and_reloads(self):
        with tempfile.TemporaryDirectory() as temp:
            code, log = self.listeners(Path(temp))
            self.assertEqual(0, code)
            for command in ('iptables', 'ip6tables'):
                self.assertIn(command + ' --wait -t mangle -I PREROUTING -j BRIDGE-EXTERNAL', log)
            rules = [line for line in log if line.startswith('-A BRIDGE-EXTERNAL')]
            self.assertEqual(2, rules.count('-A BRIDGE-EXTERNAL -j DROP'))
            self.assertEqual({'lo', 'cni0', 'flannel.1'}, {line.split()[3] for line in rules if ' -i ' in line})
            self.assertFalse(any('6443' in line or '10250' in line for line in rules))
            code, log = self.listeners(Path(temp), hooked=True)
            self.assertEqual(0, code)
            self.assertFalse(any(' -I ' in line for line in log))
            for failing in ('iptables-restore', 'ip6tables-restore', 'ip6tables'):
                self.assertNotEqual(0, self.listeners(Path(temp), failing=failing)[0], failing)

    def test_observation_needs_every_refusal_and_its_positive_control(self):
        result = Guest().run()
        self.assertEqual({'apiServer': False, 'kubelet': False}, result['filtered'])
        self.assertEqual({'apiServer': True, 'kubelet': True}, result['unfiltered'])
        for guest, reason in (
                (Guest(services=('failed',)), 'running K3s not reported ready'),
                (Guest(exposed=((2,),)), 'reachable from outside'),
                (Guest(exposed=((), (1,))), 'no positive control'),
                (Guest(services=('ready', 'starting')), 'restarted K3s not reported ready'),
                (Guest(exposed=((), ('all',), (1,))), 'did not restore'),
                (Guest(services=('ready', 'ready', 'ready')), 'stopped K3s still reported ready')):
            with self.subTest(reason), self.assertRaisesRegex(ValueError, reason):
                guest.run()

    def test_registry_lookups_and_outside_packets_are_refused_but_time_sync_is_not(self):
        k3s_boot_test.check_registry_traffic(TRAFFIC, PULLS)
        for changes in ({'dnsQueries': ['ghcr.io']}, {'dnsQueries': ['registry-1.docker.io']}, {'dnsQueries': ['registry.k8s.io.lan']},
                        {'externalIpv4Packets': 1}, {'externalIpv6Packets': 1}):
            with self.subTest(changes), self.assertRaisesRegex(ValueError, 'external traffic'):
                k3s_boot_test.check_registry_traffic({**TRAFFIC, **changes}, PULLS)
        with self.assertRaisesRegex(ValueError, 'not recorded'):
            k3s_boot_test.check_registry_traffic(TRAFFIC, {})

    def test_only_the_pinned_release_files_are_used(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            pins = {}
            for name in ('k3s', 'k3s-airgap'):
                (root / name).write_bytes(name.encode())
                pins[name] = {'asset': name, 'bytes': len(name), 'sha256': build.file_hash(root / name)}
            with patch.object(k3s_boot_test, 'k3s_policy', return_value={'platforms': {'amd64': pins}}):
                self.assertEqual({'k3s', 'k3s-airgap'}, set(k3s_boot_test.pinned_assets(root)))
                (root / 'k3s').write_bytes(b'k3S')
                with self.assertRaisesRegex(ValueError, 'differs from its pin'):
                    k3s_boot_test.pinned_assets(root)

    def test_a_guest_error_or_early_end_is_not_a_step(self):
        for sent, reason in ((b'{"step":"error","error":"AssertionError pulled"}\n', 'AssertionError pulled'), (b'', 'ended before running')):
            host, guest = socket.socketpair()
            with host, guest:
                guest.sendall(sent)
                guest.shutdown(socket.SHUT_WR)
                with self.assertRaisesRegex(ValueError, reason):
                    k3s_boot_test.Steps(host).wait('running')

    def test_reference_exchange_can_read_readiness_repeatedly_before_shutdown(self):
        boot = {'bootNonce': 'b', 'stateCreation': 'new'}
        host, guest = socket.socketpair()
        operations = []

        def serve():
            with guest, guest.makefile('rb') as reader:
                def send(kind, body):
                    guest.sendall(json.dumps({'type': kind, 'body': {'version': 1, **body}}).encode() + b'\n')
                nonces = iter(('11111111-1111-4111-8111-111111111111', '22222222-2222-4222-8222-222222222222'))
                for stage, accepted in (('early', None), ('serve', 'b')):
                    send('hello', {'stage': stage, 'acceptedBootNonce': accepted, 'guestNonce': next(nonces)})
                    request = json.loads(reader.readline())['body']
                    send('result', {'bootNonce': 'b', 'requestId': request['requestId'], 'body': {'op': 'ready'}})
                for line in reader:
                    request = json.loads(line)['body']
                    operations.append((request['requestId'], request['body']['op']))
                    answer = ({'op': 'infrastructure', 'body': {'phase': None, 'service': 'starting'}}
                              if request['body']['op'] == 'readiness' else {'op': 'ready'})
                    send('result', {'bootNonce': 'b', 'requestId': request['requestId'], 'body': answer})
                    if request['body']['op'] == 'shutdown':
                        return
        worker = threading.Thread(target=serve, daemon=True)
        worker.start()
        with host:
            host.settimeout(5)
            reference_host.runtime_exchange(host, boot, during=lambda readiness: [readiness(), readiness()])
        worker.join(5)
        self.assertEqual([(3, 'readiness'), (4, 'readiness'), (5, 'readiness'), (6, 'shutdown')], operations)


if __name__ == '__main__':
    unittest.main()
