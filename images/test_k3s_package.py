"""Synthetic K3s packaging and local-only rehearsal. No boot or publication."""
import copy
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import jsonschema

from guest.tests.test_k3s_offline import k3s_inputs, tool
from guest.tests.test_offline import SYNTHETIC_PROFILE
from guest.tests.test_runtime import runtime_inputs
from images import candidate, package, qualify
from images.guest import build, lock
from images.test_package import BoundedStream, boot_inputs, metadata, sha


STAGED_LOCK = "/opt/bridge/bundle/inputs.json"


class K3sPackageTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(patch.object(qualify, "gh", side_effect=AssertionError("unexpected release request")))
        self.enterContext(patch.object(candidate, "anonymous", side_effect=AssertionError("unexpected download")))
        self.pins = lock.k3s_policy()
        models = {}
        self.meta = {}
        for platform, arch in (("macos", "arm64"), ("windows", "amd64")):
            directory = self.root / platform
            directory.mkdir()
            meta = metadata(directory, platform)
            inputs, _, pins, config = k3s_inputs(directory, arch)
            runtime_inputs(directory, inputs)
            self.pins["platforms"][arch] = config["platforms"][arch]
            self.pins["localKmx"].update(config["localKmx"])
            for role, item in pins[SYNTHETIC_PROFILE["kmxSourceCommit"]].items():
                models.setdefault(role, {}).update(item)
            meta.update(componentLock=inputs, stateCompatibilityId=package.K3S_STATE)
            self.meta[platform] = meta
        self.enterContext(patch.dict(lock.VERSIONS, {"sourceOfflineProfile": SYNTHETIC_PROFILE}))
        self.enterContext(patch.object(lock, "MODEL_IMAGES", {SYNTHETIC_PROFILE["kmxSourceCommit"]: models}))
        self.enterContext(patch.object(lock, "k3s_policy", return_value=self.pins))

    def make(self, platform, change=None, relock=None):
        root = self.root / platform
        meta = copy.deepcopy(self.meta[platform])
        # A refused attempt leaves its files, so each one stages and packages in its own directory.
        work = Path(tempfile.mkdtemp(dir=root))
        staged = build.stage_rootfs(meta["componentLock"], source=root, out=work / "overlay")
        self.assertEqual(staged["files"][STAGED_LOCK], sha(package.canonical(staged["stagedLock"])))
        payload = b"synthetic-nonbootable-" + platform.encode()
        inputs = boot_inputs(work / "boot", meta, payload)
        # That adds synthetic extraction tools to the component lock, which a real build selects before staging.
        paths = {t["name"]: t["path"] for t in staged["stagedLock"]["tools"]}
        staged["stagedLock"]["tools"] = [dict(t, path=paths.get(t["name"], t["path"])) for t in meta["componentLock"]["tools"]]
        staged["files"][STAGED_LOCK] = sha(package.canonical(staged["stagedLock"]))
        build_record = package.read_json(inputs["build_receipt"])
        boot = package.read_json(inputs["boot_receipt"])
        endpoint = tool(meta["componentLock"], "bridge-guest")["sha256"]
        build_record["runtime"].update(binarySha256=endpoint, binaryBytes=64)
        boot["endpointSha256"] = endpoint
        build_record["recipeFiles"].update({p: v for p, v in staged["files"].items()
                                             if p.startswith("/opt/bridge/") or p in build.K3S_ROOTFS_FILES})
        build_record["stagedLock"] = staged["stagedLock"]
        if change:
            change(build_record["recipeFiles"])
        if relock:
            relock(build_record)
        inputs["build_receipt"].write_bytes(package.canonical(build_record))
        boot["buildReceiptSha256"] = sha(inputs["build_receipt"].read_bytes())
        inputs["boot_receipt"].write_bytes(package.canonical(boot))
        out = work / "package"
        manifest = package.create(BoundedStream(payload), meta, out, 17, **inputs)
        return out, manifest

    def select_prebound(self, platform):
        arch = self.meta[platform]["architecture"]
        inputs = self.meta[platform]["componentLock"]
        selected = self.pins.setdefault("prebound", dict(
            profile=lock.PREBOUND_PROFILE, kmx={}, **{k: SYNTHETIC_PROFILE[k]
                for k in ("profileSha256", "chartSha256", "artifactsSha256")}))
        selected["kmx"][arch] = self.pins["localKmx"].pop(arch)
        policy = self.pins["platforms"][arch]
        data = b"prebound-" + arch.encode()
        policy["localThree"].update(sha256=sha(data), bytes=len(data),
                                    upstreamSha256=policy["k3s-airgap"]["sha256"])
        row = tool(inputs, "k3s-airgap")
        row["sha256"] = sha(data)
        (self.root / platform / row["path"]).write_bytes(data)
        receipt = self.root / platform / "install.json"
        manifest = package.read_json(receipt)
        manifest["profile"] = lock.PREBOUND_PROFILE
        manifest["components"] = {"store": True, "publisher": True, "agent-hosts": False,
                                  "execution-workspace-dispatch": False}
        receipt.write_bytes(package.canonical(manifest))
        tool(inputs, "kmx-offline-manifest")["sha256"] = sha(receipt.read_bytes())

    def test_prebound_pair_has_its_own_profile_and_cannot_be_published(self):
        kind = package.version_policy("kind")
        for name in self.meta:
            self.select_prebound(name)
        dirs = []
        for name in self.meta:
            directory, manifest = self.make(name)
            dirs.append(directory)
            self.assertEqual(package.verify(directory / "manifest.json"), manifest)
            with self.assertRaisesRegex(ValueError, "local only"):
                package.require_draft_engine(manifest)
        out = self.root / "pair.json"
        candidate.rehearse_k3s(dirs, out)
        result = package.read_json(out)
        self.assertEqual("bridge-k3s-prebound.service", result["identity"]["service"])
        self.assertFalse(result["publicationReady"])
        self.assertEqual(kind, package.version_policy("kind"))
        self.assertEqual(lock.VERSIONS["sourceOfflineProfile"], SYNTHETIC_PROFILE)

    def test_prebound_on_just_one_target_is_not_a_pair(self):
        self.select_prebound("macos")
        dirs = [self.make(platform)[0] for platform in self.meta]
        out = self.root / "pair.json"
        with self.assertRaisesRegex(ValueError, "paired K3s build"):
            candidate.rehearse_k3s(dirs, out)
        self.assertFalse(out.exists())

    def test_prebound_rejects_unrelated_tool_or_profile_even_if_stock_is_valid(self):
        self.select_prebound("windows")
        profile = self.pins["prebound"]
        self.pins["localKmx"]["amd64"] = profile["kmx"]["amd64"].copy()
        for key in ("chartSha256", "profileSha256", "artifactsSha256", "profile", "kmx"):
            with self.subTest(key=key), patch.dict(profile, {key: {} if key == "kmx" else "9"*64}):
                with self.assertRaises(ValueError):
                    package.validate_metadata(self.meta["windows"])
        package.validate_metadata(self.meta["windows"])

    def test_reduced_archive_stages_exact_local_unit_in_both_packages(self):
        for platform, arch in (("macos", "arm64"), ("windows", "amd64")):
            with self.subTest(platform=platform):
                inputs = self.meta[platform]["componentLock"]
                chosen = tool(inputs, "k3s-airgap")
                pins = self.pins["platforms"][arch]
                old = pins["k3s-airgap"]
                derivative = pins["localFour"]
                data = b"local-test-" + arch.encode()
                derivative.update(upstreamSha256=old["sha256"], sha256=sha(data), bytes=len(data))
                (self.root / platform / chosen["path"]).write_bytes(data)
                chosen["sha256"] = sha(data)
                directory, manifest = self.make(platform)
                service = directory.parent / "overlay/etc/systemd/system/bridge-k3s.service"
                configured = Path(lock.__file__).with_name("rootfs") / "bridge-k3s-four.service"
                self.assertEqual(service.read_bytes(), configured.read_bytes())
                self.assertEqual(manifest, package.verify(directory / "manifest.json"))
                with self.assertRaises(ValueError):
                    package.require_draft_engine(manifest)

    def test_rehearsal_retains_frozen_contract_and_checks_both_payloads(self):
        schema = package.read_json(Path(package.__file__).with_name("manifest.schema.json"))
        dirs = []
        for platform, launch in (("macos", "uefi"), ("windows", "linux-direct")):
            directory, manifest = self.make(platform)
            dirs.append(directory)
            jsonschema.validate(manifest, schema)
            self.assertEqual(launch, manifest["defaultLaunch"])
            self.assertEqual(package.K3S_STATE, manifest["stateCompatibilityId"])
            c = manifest["components"]
            self.assertEqual(self.pins["version"], c["kubernetes"]["version"])
            self.assertEqual(self.pins["platforms"][manifest["target"]["architecture"]]["kindSha256"], c["kind"]["sha256"])
            self.assertNotEqual(package.version_policy("kind")[1], c["versionPolicySha256"])
            self.assertFalse(manifest["publicationReady"])
            self.assertEqual(manifest, package.verify(directory / "manifest.json"))
        out = self.root / "report.json"
        candidate.rehearse_k3s(dirs, out)
        report = package.read_json(out)
        self.assertFalse(report["publicationReady"] or report["bootVerified"])
        self.assertEqual({"macos-arm64", "windows-amd64"}, set(report["targets"]))
        with self.assertRaises(FileExistsError):
            candidate.rehearse_k3s(dirs, out)
        for inside in (dirs[0] / "pair.json", dirs[1] / "nested" / "pair.json"):
            with self.assertRaisesRegex(ValueError, "outside the package directories"):
                candidate.rehearse_k3s(dirs, inside)
            self.assertFalse(inside.exists())
        partial = self.root / "partial.json"
        for subset in (dirs[:1], [dirs[0], dirs[0]]):
            with self.assertRaises(ValueError):
                candidate.rehearse_k3s(subset, partial)
        next(dirs[1].glob("*.part-000000")).write_bytes(b"corrupt")
        with self.assertRaises(ValueError):
            candidate.rehearse_k3s(dirs, partial)
        self.assertFalse(partial.exists())

    def test_neither_engine_can_claim_the_other_state(self):
        for bad in ("engineering-3ba375ba", "bridge-k3s-host-v2"):
            with self.assertRaises(ValueError):
                package.validate_metadata(dict(self.meta["macos"], stateCompatibilityId=bad))
        original = metadata(self.root)
        self.assertEqual("kind", package.image_engine(package.validate_metadata(original)))
        with self.assertRaises(ValueError):
            package.validate_metadata(dict(original, stateCompatibilityId=package.K3S_STATE))

    def test_independent_manifest_validation_rejects_drift(self):
        _, manifest = self.make("windows")
        for key in ("k3s", "k3s-airgap", "kind", "kmx", "state", "version", "policy", "vekil", "chart", "missing"):
            with self.subTest(key=key):
                changed = copy.deepcopy(manifest)
                c = changed["components"]
                if key == "state":
                    changed["stateCompatibilityId"] = "engineering-3ba375ba"
                elif key == "version":
                    c["kubernetes"]["version"] = lock.VERSIONS["kubernetes"]
                elif key == "policy":
                    c["versionPolicySha256"] = package.version_policy("kind")[1]
                elif key == "vekil":
                    c["vekil"]["manifestDigest"] = "sha256:" + "c" * 64
                elif key == "chart":
                    c["orka"]["chartSha256"] = "2" * 64
                elif key == "missing":
                    c["tools"].remove(tool(c, "k3s-airgap"))
                else:
                    tool(c, key)["sha256"] = "5" * 64
                    if key == "kind":
                        c["kind"]["sha256"] = "5" * 64
                with self.assertRaises(ValueError):
                    package.validate_manifest(changed)

    def test_refuses_forged_staged_recipe_even_if_receipt_hashes_match(self):
        with self.assertRaisesRegex(ValueError, "staged tool mismatch"):
            self.make("windows", lambda files: files.pop("/opt/bridge/bundle/tools/k3s"))
        with self.assertRaisesRegex(ValueError, "kind payload"):
            self.make("macos", lambda files: files.update({"/opt/bridge/bundle/node.docker.tar": "f" * 64}))

    def test_refuses_missing_or_changed_cache_module_with_matching_receipts(self):
        path = "/opt/bridge/guest/cache.py"
        with self.assertRaisesRegex(ValueError, "guest recipe mismatch"):
            self.make("windows", lambda files: files.pop(path))
        with self.assertRaisesRegex(ValueError, "guest recipe mismatch"):
            self.make("macos", lambda files: files.update({path: "e" * 64}))

    def test_refuses_recipe_without_the_staged_runtime_lock(self):
        with self.assertRaisesRegex(ValueError, "runtime lock missing"):
            self.make("windows", lambda files: files.pop(STAGED_LOCK))

    def test_refuses_a_recipe_without_the_registry_or_listener_policy(self):
        for index, path in enumerate(("/etc/rancher/k3s/registries.yaml", "/usr/lib/bridge/k3s-listeners")):
            with self.subTest(path), self.assertRaisesRegex(ValueError, "guest recipe mismatch"):
                self.make(("windows", "macos")[index], lambda files, path=path: files.pop(path))

    def refuse_staged_lock(self, reason, relock, platform="windows"):
        with self.assertRaisesRegex(ValueError, reason):
            self.make(platform, relock=relock)

    def test_refuses_a_staged_lock_that_is_not_the_packaged_inputs(self):
        def record(build_record, staged):
            build_record["stagedLock"] = staged
            build_record["recipeFiles"][STAGED_LOCK] = sha(package.canonical(staged))
        self.refuse_staged_lock("lock bytes mismatch", lambda r: r["recipeFiles"].update({STAGED_LOCK: "f" * 64}))
        self.refuse_staged_lock("lock not recorded", lambda r: r.pop("stagedLock"))
        self.refuse_staged_lock("lock bytes mismatch", lambda r: r["stagedLock"]["packages"][0].update(sha256="e" * 64))

        # Valid locks with consistent bytes, for other selected software and for the other platform.
        def other_software(build_record):
            staged = copy.deepcopy(build_record["stagedLock"])
            staged["packages"][0]["sha256"] = "e" * 64
            lock.validate_lock(staged, production=False)
            record(build_record, staged)
        self.refuse_staged_lock("selects other inputs", other_software)
        other = build.stage_rootfs(self.meta["macos"]["componentLock"], source=self.root / "macos", out=self.root / "other")["stagedLock"]
        self.refuse_staged_lock("selects other inputs", lambda r: record(r, other))

    def test_refuses_a_staged_lock_whose_paths_the_recipe_does_not_record(self):
        bundle = "/opt/bridge/bundle/"

        def moved(group, name, field):
            def change(build_record):
                next(row for row in build_record["stagedLock"][group] if row["name"] == name)[field] = "missing/" + name
                build_record["recipeFiles"][STAGED_LOCK] = sha(package.canonical(build_record["stagedLock"]))
            return change

        def dropped(group, name, field):
            def change(build_record):
                row = next(row for row in build_record["stagedLock"][group] if row["name"] == name)
                del build_record["recipeFiles"][bundle + row[field]]
            return change
        for change in (moved("tools", "k3s", "path"), moved("tools", "k3s-airgap", "path"), moved("tools", "orka-images", "path"),
                       dropped("tools", "orka-images", "path"), moved("components", "controller", "archive"),
                       dropped("components", "controller", "archive"), dropped("components", "model-launcher", "archive")):
            self.refuse_staged_lock("names an unrecorded file", change)

    def test_rehearsal_rejects_cross_build_pair(self):
        self.meta["windows"]["imageId"] = "another-build"
        dirs = [self.make(p)[0] for p in self.meta]
        out = self.root / "report.json"
        with self.assertRaisesRegex(ValueError, "paired K3s build"):
            candidate.rehearse_k3s(dirs, out)
        self.assertFalse(out.exists())

    def test_local_manifest_cannot_reach_a_draft(self):
        directory, manifest = self.make("macos")
        meta = self.meta["macos"]
        path = directory / "manifest.json"
        checksum = qualify.file_hash(path)
        with self.assertRaisesRegex(ValueError, "local only"):
            qualify.draft({}, directory, checksum)
        with self.assertRaisesRegex(ValueError, "local only"):
            qualify.bind_metadata({}, meta)
        policy = candidate.load_policy()
        target = "macos-arm64"
        policy["images"][target]["manifestSha256"] = checksum
        (self.root / (target + ".json")).write_bytes(path.read_bytes())
        with patch.object(candidate, "MANIFESTS", self.root), self.assertRaisesRegex(ValueError, "local only"):
            candidate.inventory(policy)
        inputs = meta["componentLock"]
        previews = {inputs["sourceCommit"]: {"arm64": lock.input_identity(inputs)}}
        with self.assertRaisesRegex(ValueError, "K3s requires local v2 source inputs"):
            lock.validate_lock(inputs, production=True, source_previews=previews)
