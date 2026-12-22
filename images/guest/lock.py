"""Validate operator-selected, local guest inputs before any collection or boot."""
import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import sys

GuestLock = dict[str, object]
VERSIONS = json.loads(Path(__file__).with_name("versions.json").read_text())
ROLES = {"kind-node", "controller", "ai-worker", "general-worker", "publisher", "session-loader", "vekil", "telegram", "teams"}
MODEL_ROLES = ("vekil", "model-launcher")
# The selected kmx copilot-v1 profile consumes these platform manifests with Never.
# Its launcher is independent of the session-loader image in the core manifest.
MODEL_IMAGES = {
    "eb872e8ba1ea5d28ba4640ef5004715eae2e35b4": {
        "vekil": {
            "repository": "ghcr.io/sozercan/vekil",
            "amd64": "sha256:b885b08ca26abb6362fee830cc683c255ec740da28ffcb48b711232ffebf2040",
            "arm64": "sha256:9c1788a001e9abac79286d5cb5ccf43cbce67fe9391f68fefc835cfce0947948",
        },
        "model-launcher": {
            "repository": "docker.io/library/busybox",
            "amd64": "sha256:5624bb6777cf469b1fb50ae3f981b15d2715ee2fffaf20b9998cfb7843726835",
            "arm64": "sha256:a4b7bbbb14a7e50bec3f6cbc4e2560c9b6792a7ae7062637bdfc25793817d4ff",
        },
    },
}
HEX = r"[0-9a-f]{64}"
DIGEST = r"sha256:" + HEX
NAME = r"[a-z0-9][a-z0-9+.-]{0,95}"
REPOSITORY = r"(?:localhost|[a-z0-9.-]+\.[a-z0-9.-]+|[a-z0-9.-]+:[0-9]+)/[a-z0-9]+(?:[._/-][a-z0-9]+)*"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def shape(value, required, optional=()):
    require(isinstance(value, dict), "expected object")
    require(set(required) <= value.keys() <= set(required) | set(optional), "missing or unknown fields")


def matches(value, pattern):
    return isinstance(value, str) and re.fullmatch(pattern, value) is not None


def json_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "duplicate JSON key")
        result[key] = value
    return result


def read_json(data):
    try:
        return json.loads(data, object_pairs_hook=json_object)
    except RecursionError as error:
        raise ValueError("JSON nesting exceeds decoder limit") from error


def load_lock(path: Path) -> GuestLock:
    value = read_json(path.read_bytes())
    validate_lock(value, production=False)
    return value


def relative_path(value):
    require(isinstance(value, str) and value and "\\" not in value, "invalid input path")
    path = PurePosixPath(value)
    require(not path.is_absolute() and all(p not in ("", ".", "..") for p in value.split("/")), "invalid input path")
    return path


def locked_file(root: Path, value: str) -> Path:
    relative = relative_path(value)
    root = root.resolve(strict=True)
    path = root
    for part in relative.parts:
        path = path / part
        require(not path.is_symlink(), "input symlink is not allowed")
    require(path.is_file() and path.resolve().is_relative_to(root), "missing or escaped input file")
    return path


def file_hash(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def checked_file(root, path, digest):
    require(matches(digest, HEX), "invalid file checksum")
    result = locked_file(root, path)
    require(file_hash(result) == digest, "input checksum mismatch: " + path)
    return result


def artifact_list(value):
    require(isinstance(value, list) and value, "missing artifacts")
    names = set()
    for item in value:
        shape(item, ("name", "version", "path", "sha256"))
        require(matches(item["name"], NAME) and item["name"] not in names, "invalid or duplicate artifact name")
        names.add(item["name"])
        version = item["version"]
        require(isinstance(version, str) and version and version.lower() not in {"latest", "main", "master", "head", "dev"}, "moving artifact version")
        require(matches(item["sha256"], HEX), "invalid artifact checksum")
        relative_path(item["path"])


def guest_engine(lock):
    engine = lock.get("engine", "kind")
    require(engine in ("kind", "k3s-host"), "unsupported guest engine")
    return engine


def guest_tool_names(lock):
    return ("kmx", "k3s" if guest_engine(lock) == "k3s-host" else "kind", "helm", "kubectl")


def k3s_policy():
    return read_json(Path(__file__).with_name("k3s-versions.json").read_bytes())


def airgap_selection(policy, arch, archive):
    platform = policy["platforms"][arch]
    require(archive["version"] == policy["version"], "K3s platform pins differ")
    upstream = platform["k3s-airgap"]["sha256"]
    if archive["sha256"] == upstream:
        return None
    selection = next((platform[name] for name in ("localFour", "localThree")
                      if name in platform and archive["sha256"] == platform[name]["sha256"]), None)
    require(selection is not None and selection["version"] == policy["version"]
            and selection["upstreamSha256"] == upstream and selection["sha256"] == archive["sha256"],
            "K3s platform pins differ")
    return selection


def airgap_service(policy, architecture, archive):
    selection = airgap_selection(policy, architecture, archive)
    if selection is None:
        return "bridge-k3s.service"
    if selection == policy["platforms"][architecture].get("localThree"):
        return "bridge-k3s-prebound.service"
    return "bridge-k3s-four.service"


def check_airgap_service(archive, unit, size):
    policy = k3s_policy()
    for arch, platform in policy["platforms"].items():
        if archive["sha256"] == platform["k3s-airgap"]["sha256"]:
            return
        if any(archive["sha256"] == platform.get(key, {}).get("sha256") for key in ("localFour", "localThree")):
            selection = airgap_selection(policy, arch, archive)
            require(selection is not None and selection["bytes"] == size
                    and hashlib.sha256(unit).hexdigest() == selection["serviceSha256"],
                    "K3s reduced archive requires the pinned service and size")
            return
    raise ValueError("unknown K3s archive")


PREBOUND_PROFILE = "orka-3cb1f0df-local-single-node-prebound/v1"
K3S_KUBECTL_SHA256 = "df4b4f131335d6aa477853ab2f47ac070da498f71303a15cf770884033ccdbae"


def validate_k3s_tools(architecture, tools):
    required = {"kmx", "k3s", "helm", "kubectl", "kind", "k3s-airgap", "kmx-offline-manifest", "orka-images"}
    build = {"bridge-guest", "bridge-guest-provenance", "qemu-img", "guestfish", "virt-resize",
             "virt-customize", "unmkinitramfs", "readelf", "dpkg-query"}
    require(required <= tools.keys() <= required | build, "K3s offline tool closure differs")
    policy = k3s_policy()
    platform = policy["platforms"][architecture]
    require(tools["kind"]["sha256"] == platform["kindSha256"], "build-only kind binary differs")
    require(tools["k3s"]["version"] == policy["version"]
            and tools["k3s"]["sha256"] == platform["k3s"]["sha256"], "K3s platform pins differ")
    service = airgap_service(policy, architecture, tools["k3s-airgap"])
    if service == "bridge-k3s-prebound.service":
        selected = policy.get("prebound")
        require(isinstance(selected, dict) and selected.get("profile") == PREBOUND_PROFILE,
                "K3s local storage controller required for this profile")
        shape(selected, ("profile", "profileSha256", "chartSha256", "artifactsSha256", "kmx"))
        require(all(matches(selected[key], HEX) for key in ("profileSha256", "chartSha256", "artifactsSha256")),
                "invalid prebound profile pins")
        builds = selected["kmx"]
        require(isinstance(builds, dict) and builds.keys() <= {"arm64", "amd64"},
                "invalid prebound platforms")
    else:
        selected = VERSIONS["sourceOfflineProfile"]
        require(selected["profile"] != PREBOUND_PROFILE, "prebound profile requires the matching K3s archive")
        builds = policy["localKmx"]
    client = tools["kubectl"]
    if client["version"].startswith("k3s-kubectl/") or client["sha256"] == K3S_KUBECTL_SHA256:
        require(client["version"] == "k3s-kubectl/" + policy["version"]
                and client["sha256"] == K3S_KUBECTL_SHA256, "K3s kubectl launcher differs")
    kmx = builds.get(architecture)
    require(kmx is not None, "no local K3s kmx build pinned for " + architecture)
    shape(kmx, ("revision", "version", "sha256"))
    require(matches(kmx["sha256"], HEX) and matches(kmx["revision"], r"[0-9a-f]{40}")
            and kmx["revision"] != VERSIONS["sourceOfflineProfile"]["kmxSourceCommit"]
            and kmx["sha256"] != platform["kindOnlyKmxSha256"]
            and tools["kmx"]["version"] == tools["kmx-offline-manifest"]["version"] == kmx["version"]
            and tools["kmx"]["sha256"] == kmx["sha256"], "local K3s kmx pins differ")
    return selected, kmx, service


def input_identity(lock: dict) -> str:
    """Identity policy excludes storage paths/tar headers, not selected software."""
    identity = {key: lock[key] for key in ("architecture", "sourceCommit", "nodeLocalRef", "kmxProfileSha256")}
    if guest_engine(lock) != "kind":
        identity["engine"] = lock["engine"]
    identity["orka"] = {key: lock["orka"][key] for key in ("mode", "identity", "chartSha256")}
    identity["components"] = sorted(
        [{key: item.get(key) for key in ("name", "repository", "manifestDigest", "configDigest", "indexDigest")} for item in lock["components"]],
        key=lambda item: item["name"],
    )
    for group in ("packages", "tools"):
        identity[group] = sorted(
            [{key: item[key] for key in ("name", "version", "sha256")} for item in lock[group]],
            key=lambda item: item["name"],
        )
    data = json.dumps(identity, sort_keys=True, separators=(",", ":")).encode()
    return hashlib.sha256(data).hexdigest()


def model_images(lock):
    """Image-owned closure, separate from kmx's unchanged core install manifest."""
    if lock["schemaVersion"] == "bridge-guest-inputs/v1":
        return []
    require(lock["schemaVersion"] == "bridge-guest-inputs/v2", "unsupported input schema")
    components = {c["name"]: c for c in lock["components"]}
    require(set(MODEL_ROLES) <= components.keys(), "model image closure is incomplete")
    if lock["orka"]["mode"] == "source":
        selected = MODEL_IMAGES.get(VERSIONS["sourceOfflineProfile"]["kmxSourceCommit"])
        if selected is None:
            raise ValueError("model image profile is unavailable")
        for name in MODEL_ROLES:
            pin, actual = selected[name], components[name]
            require(actual["repository"] == pin["repository"]
                    and actual["manifestDigest"] == pin.get(lock["architecture"]), "model image profile pins differ")
    return [components[name] for name in MODEL_ROLES]


def validate_source_offline(lock, manifest=None):
    """The selected source bundle must match reviewed pins, not its own assertions."""
    if lock['orka']['mode'] != 'source':
        return
    tools = {t['name']: t for t in lock['tools']}
    require({'kmx', 'orka-images', 'kmx-offline-manifest'} <= tools.keys(), 'source offline tools required')
    if guest_engine(lock) == 'k3s-host':
        selected, kmx, _ = validate_k3s_tools(lock['architecture'], tools)
        revision = kmx['revision']
    else:
        selected = VERSIONS['sourceOfflineProfile']
        revision = selected['kmxSourceCommit']
    require(lock['kmxProfileSha256'] == selected['profileSha256']
            and lock['orka']['chartSha256'] == selected['chartSha256']
            and tools['orka-images']['sha256'] == selected['artifactsSha256'], 'source offline profile pins differ')
    if manifest is not None:
        if selected['profile'] == PREBOUND_PROFILE:
            flags = manifest['components']
            require(guest_engine(lock) == 'k3s-host' and flags.get('agent-hosts') is False
                    and flags.get('execution-workspace-dispatch') is False
                    and flags.get('store') is True and flags.get('publisher') is True,
                    'prebound storage component mismatch')
        require(manifest['profile'] == selected['profile']
                and manifest['kmx']['revision'] == revision, 'source offline profile or kmx revision differs')


def validate_lock(lock: dict, *, production: bool, source_previews=None) -> None:
    shape(lock, ("schemaVersion", "architecture", "sourceCommit", "orka", "components", "packages", "tools", "nodeLocalRef", "kmxProfileSha256"), ("engine",))
    require(lock["schemaVersion"] in ("bridge-guest-inputs/v1", "bridge-guest-inputs/v2"), "unsupported input schema")
    roles = ROLES if lock["schemaVersion"] == "bridge-guest-inputs/v1" else ROLES | {"model-launcher"}
    require(lock["architecture"] in ("amd64", "arm64"), "unsupported architecture")
    require(matches(lock["sourceCommit"], r"[0-9a-f]{40}"), "invalid source commit")
    orka = lock["orka"]
    shape(orka, ("mode", "identity", "chartPath", "chartSha256"))
    engine = guest_engine(lock)
    if engine == "k3s-host":
        require(not production and orka["mode"] == "source" and lock["schemaVersion"] == "bridge-guest-inputs/v2",
                "K3s requires local v2 source inputs")
    require(matches(orka["chartSha256"], HEX), "invalid chart checksum")
    relative_path(orka["chartPath"])
    profile = lock["kmxProfileSha256"]
    require(profile is None or matches(profile, HEX), "invalid kmx profile checksum")
    if orka["mode"] == "source":
        require(not production or source_previews is not None, "production requires an Orka release including #833")
        require(lock["sourceCommit"] == orka["identity"] == VERSIONS["orkaSource"], "source identity mismatch")
    else:
        require(orka["mode"] == "release" and isinstance(orka["identity"], str), "unsupported Orka mode")
        approved = VERSIONS["releaseProfiles"].get(orka["identity"])
        # A bundle's own assertion that it includes #833 is not an approval.
        require(approved is not None, "no reviewed release profile including #833")
        require(profile is not None, "release requires kmx profile")
    components = lock["components"]
    require(isinstance(components, list), "missing components")
    names = set()
    for item in components:
        shape(item, ("name", "repository", "manifestDigest", "configDigest", "archive", "archiveSha256"), ("indexDigest", "indexPath"))
        require(item["name"] in roles and item["name"] not in names, "invalid or duplicate component")
        names.add(item["name"])
        require(matches(item["repository"], REPOSITORY), "repository must be explicit and untagged")
        for field in ("manifestDigest", "configDigest"):
            require(matches(item[field], DIGEST), "invalid component digest")
        require(matches(item["archiveSha256"], HEX), "invalid archive checksum")
        relative_path(item["archive"])
        require(("indexDigest" in item) == ("indexPath" in item), "incomplete release index proof")
        if "indexDigest" in item:
            require(matches(item["indexDigest"], DIGEST), "invalid index digest")
            relative_path(item["indexPath"])
    require(names == roles, "required component closure is incomplete")
    model_images(lock)
    node = next(c for c in components if c["name"] == "kind-node")
    expected = "kindest/node:bridge-" + node["manifestDigest"][7:23] + "-" + lock["architecture"]
    require(lock["nodeLocalRef"] == expected, "node local tag must be derived from its platform digest")
    artifact_list(lock["packages"])
    artifact_list(lock["tools"])
    tools = {t["name"]: t for t in lock["tools"]}
    require("kind" in tools and tools["kind"]["version"] == VERSIONS["kind"], "kind version mismatch")
    if engine == "kind":
        require(not {"k3s", "k3s-airgap"}.intersection(tools), "K3s tools require k3s-host")
    bases = [p for p in lock["packages"] if p["name"] == "debian-base"]
    require(len(bases) == 1 and bases[0]["version"] == VERSIONS["debianBase"], "Debian base version mismatch")
    if orka["mode"] == "source" and (engine == "k3s-host" or "kmx-offline-manifest" in tools):
        validate_source_offline(lock)
    if orka["mode"] == "source" and production:
        require((source_previews or {}).get(orka["identity"], {}).get(lock["architecture"]) == input_identity(lock),
                "source preview input identity not approved")
        # Preview publication is narrower than source development, not release admission.
        validate_source_offline(lock)
    if orka["mode"] == "release":
        require(approved.get(lock["architecture"]) == input_identity(lock), "release profile input identity mismatch")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["validate"])
    parser.add_argument("--lock", type=Path, required=True)
    parser.add_argument("--mode", choices=["source", "release"], required=True)
    args = parser.parse_args()
    try:
        value = load_lock(args.lock)
        validate_lock(value, production=args.mode == "release")
    except (ValueError, OSError, TypeError) as error:
        print("guest lock: " + str(error), file=sys.stderr)
        return 2
    print("input identities valid; bytes and runtime remain unverified")
    return 0


if __name__ == "__main__":
    sys.exit(main())
