import hashlib
import json
from pathlib import Path
import tempfile
import unittest

from guest import lock, prebound_policy


class ProfileProposalTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.builds = []
        platforms = {}
        for arch, machine in (("amd64", 62), ("arm64", 183)):
            path = root / arch
            path.write_bytes(b"\x7fELF\x02\x01\x01" + bytes(11) + machine.to_bytes(2, "little"))
            self.builds.append((arch, dict(sha256=lock.file_hash(path), revision="a"*40, version="v2"), path))
            platforms[arch] = dict(manifestDigest="sha256:" + "2"*64, configDigest="sha256:" + "3"*64)
        images = {name: dict(platforms=platforms.copy()) for name in
                  ("controller", "publisher", "ai-worker", "general-worker", "session-loader")}
        install = dict(chart=dict(sha256="d"*64), artifacts=dict(sha256="e"*64), images=images)
        self.catalog = dict(profile=lock.PREBOUND_PROFILE, node=dict(platforms=platforms), install=install,
                            orka=dict(mode="source", identity=lock.VERSIONS["orkaSource"]))

    def propose(self, digest=None):
        data = json.dumps(self.catalog).encode()
        return prebound_policy.propose(data, digest or hashlib.sha256(data).hexdigest(), self.builds)

    def test_both_architectures_require_all_images_even_with_both_executables(self):
        result = self.propose()
        self.assertEqual(result["kmx"], {arch: record for arch, record, _ in self.builds})
        del self.catalog["install"]["images"]["controller"]["platforms"]["amd64"]
        with self.assertRaisesRegex(ValueError, "amd64 entry for controller"):
            self.propose()
        self.builds.pop(0)
        self.assertEqual(set(self.propose()["kmx"]), {"arm64"})

    def test_catalog_and_binary_digests_are_independent(self):
        with self.assertRaisesRegex(ValueError, "different kmx catalog"):
            self.propose("0"*64)
        self.builds[0][1]["sha256"] = "c"*64
        with self.assertRaisesRegex(ValueError, "binary digest"):
            self.propose()

    def test_wrong_architecture_or_mixed_builds_refuse(self):
        self.builds[1][1]["revision"] = "f"*40
        with self.assertRaisesRegex(ValueError, "builds differ"):
            self.propose()
        self.builds[1] = ("arm64", *self.builds[0][1:])
        with self.assertRaisesRegex(ValueError, "architecture"):
            self.propose()
