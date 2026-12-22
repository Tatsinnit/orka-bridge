"""Prepare independent offline pins for review. Never installs or publishes a policy."""
import argparse
import hashlib
import json
from pathlib import Path

if __package__:
    from . import lock
else:
    import lock


def read(path):
    lock.require(path.is_file() and not path.is_symlink(), "regular local file required")
    return path.read_bytes()


def propose(profile_bytes, profile_sha256, builds):
    lock.require(hashlib.sha256(profile_bytes).hexdigest() == profile_sha256, "different kmx catalog")
    catalog = lock.read_json(profile_bytes)
    lock.require(catalog["profile"] == lock.PREBOUND_PROFILE
                 and catalog["orka"] == {"mode": "source", "identity": lock.VERSIONS["orkaSource"]},
                 "unexpected Orka profile")
    install = catalog["install"]
    roles = {"controller", "ai-worker", "general-worker", "publisher", "session-loader"}
    lock.require(set(install["images"]) == roles, "unexpected offline workload set")
    chart = install["chart"]["sha256"]
    artifacts = install["artifacts"]["sha256"]
    lock.require(lock.matches(chart, lock.HEX) and lock.matches(artifacts, lock.HEX),
                 "invalid Orka artifact identities")
    policy = lock.k3s_policy()
    lock.require(bool(builds), "missing kmx builds")
    pins = {}
    release = None
    for arch, identity, binary in builds:
        lock.require(arch in ("arm64", "amd64") and arch not in pins, "unexpected or duplicate platform")
        for name, image in [("node", catalog["node"]), *install["images"].items()]:
            entry = image["platforms"].get(arch)
            lock.require(entry is not None and all(lock.matches(entry.get(key), lock.DIGEST)
                                                   for key in ("manifestDigest", "configDigest")),
                         f"kmx catalog has no complete {arch} entry for {name}")
        lock.shape(identity, ("revision", "sha256", "version"))
        lock.require(lock.matches(identity["revision"], r"[0-9a-f]{40}")
                     and identity["revision"] != lock.VERSIONS["sourceOfflineProfile"]["kmxSourceCommit"]
                     and isinstance(identity["version"], str) and identity["version"]
                     and identity["sha256"] != policy["platforms"][arch]["kindOnlyKmxSha256"],
                     "ineligible kmx build")
        lock.require(binary.is_file() and not binary.is_symlink() and lock.file_hash(binary) == identity["sha256"],
                     "kmx binary digest differs")
        with binary.open("rb") as f:
            header = f.read(20)
        machine = {"amd64": 62, "arm64": 183}[arch]
        lock.require(len(header) == 20 and header[:7] == b"\x7fELF\x02\x01\x01"
                     and int.from_bytes(header[18:20], "little") == machine, "wrong kmx binary architecture")
        build = identity["revision"], identity["version"]
        lock.require(release is None or build == release, "kmx builds differ")
        release = build
        pins[arch] = identity
    return dict(profile=catalog["profile"], profileSha256=profile_sha256, chartSha256=chart,
                artifactsSha256=artifacts, kmx=pins)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--catalog", type=Path, required=True)
    parser.add_argument("--catalog-sha256", required=True)
    parser.add_argument("--build", nargs=3, action="append", metavar=("ARCH", "IDENTITY", "BINARY"), required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    try:
        builds = [(arch, lock.read_json(read(Path(record))), Path(binary)) for arch, record, binary in args.build]
        proposal = propose(read(args.catalog), args.catalog_sha256, builds)
        with args.out.open("x") as stream:
            json.dump({"prebound": proposal}, stream, sort_keys=True, indent=2)
            stream.write("\n")
    except (ValueError, OSError, KeyError, AttributeError, TypeError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
