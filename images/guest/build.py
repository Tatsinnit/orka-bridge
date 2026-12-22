"""Assemble an uninitialized OS offline; reference instrumentation is separate."""
import argparse
import hashlib
import json
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING

if __package__ or TYPE_CHECKING:
    from . import lock as guest_lock
    from .lock import (
        VERSIONS,
        check_airgap_service,
        checked_file,
        file_hash,
        guest_engine,
        guest_tool_names,
        load_lock,
        require,
        validate_lock,
    )
    from .offline import stage_bundle
else:
    import lock as guest_lock
    from lock import (
        VERSIONS,
        check_airgap_service,
        checked_file,
        file_hash,
        guest_engine,
        guest_tool_names,
        load_lock,
        require,
        validate_lock,
    )
    from offline import stage_bundle

OS_BYTES, STATE_BYTES = 16 * 1024**3, 32 * 1024**3
ROOTFS_FILES = {
    "/usr/lib/bridge/check-state": "check-state",
    "/etc/systemd/system/bridge-guest.service": "bridge-guest.service",
    "/etc/initramfs-tools/hooks/bridge-state": "initramfs/hooks/bridge-state",
    "/etc/initramfs-tools/scripts/local-bottom/bridge-state": "initramfs/scripts/local-bottom/bridge-state",
    "/etc/systemd/system/bridge-state.service": "bridge-state.service",
    "/etc/systemd/system/docker.service.d/bridge-state.conf": "daemon-state.conf",
    "/etc/systemd/system/containerd.service.d/bridge-state.conf": "daemon-state.conf",
    "/etc/docker/daemon.json": "daemon.json",
    "/etc/containerd/config.toml": "containerd.toml",
    "/etc/udev/rules.d/61-bridge-control.rules": "61-bridge-control.rules",
    "/etc/default/grub": "grub",
    "/etc/systemd/network/80-bridge.network": "80-bridge.network",
    "/etc/systemd/system.conf.d/bridge.conf": "system.conf",
    "/etc/dpkg/dpkg.cfg.d/bridge-excludes": "dpkg-excludes",
}
K3S_ROOTFS_FILES = {
    "/etc/systemd/system/bridge-k3s.service": "bridge-k3s.service",
    "/etc/systemd/system/bridge-infrastructure.service": "bridge-infrastructure-k3s.service",
    "/etc/rancher/k3s/registries.yaml": "k3s-registries.yaml",
    "/usr/lib/bridge/k3s-listeners": "k3s-listeners",
}
# The same paths dpkg-excludes keeps out of selected packages, removed from the base too.
UNREAD_PATHS = ("for d in /usr/share/man /usr/share/info; do if [ -d $d ]; then find $d -mindepth 1 -delete; fi; done; "
                "if [ -d /usr/share/locale ]; then find /usr/share/locale -path '*/LC_MESSAGES/*.mo' -delete; fi")
# Base-image packages nothing in the guest runs: editors, manuals, locales, cloud-init and its Python
# libraries, netplan and dhclient (networkd owns the link), remote login, sudo, fetchers, debugging
# and reporting tools. Nothing left depends on them; dpkg refuses the purge rather than break one.
UNUSED_PACKAGES = (
    "apt-listchanges", "bash-completion", "bind9-host", "bind9-libs", "cloud-guest-utils", "cloud-image-utils",
    "cloud-init", "cloud-initramfs-growroot", "cloud-utils", "eject", "file", "genisoimage", "groff-base",
    "isc-dhcp-client", "libicu72", "libmagic-mgc", "libmagic1", "libnetplan0", "libpci3", "libxml2", "locales",
    "man-db", "manpages", "nano", "netplan.io", "openssh-client", "openssh-server", "openssh-sftp-server",
    "pci.ids", "pciutils", "python3-apt", "python3-attr", "python3-blinker", "python3-certifi",
    "python3-cffi-backend", "python3-chardet", "python3-charset-normalizer", "python3-configobj",
    "python3-cryptography", "python3-dbus", "python3-debconf", "python3-debian", "python3-debianbts",
    "python3-distro", "python3-distro-info", "python3-httplib2", "python3-idna", "python3-jinja2",
    "python3-json-pointer", "python3-jsonpatch", "python3-jsonschema", "python3-jwt", "python3-markdown-it",
    "python3-markupsafe", "python3-mdurl", "python3-netifaces", "python3-oauthlib", "python3-pkg-resources",
    "python3-pycurl", "python3-pygments", "python3-pyparsing", "python3-pyrsistent", "python3-pysimplesoap",
    "python3-reportbug", "python3-requests", "python3-rich", "python3-serial", "python3-six", "python3-urllib3",
    "python3-yaml", "qemu-utils", "reportbug", "screen", "ssh-import-id", "sudo", "tcpdump", "traceroute",
    "unattended-upgrades", "vim", "vim-common", "vim-runtime", "vim-tiny", "wget",
)
ARM64_UNUSED_PACKAGES = (
    "binutils", "binutils-aarch64-linux-gnu", "binutils-common", "git", "git-man", "libbinutils", "libctf-nobfd0",
    "libctf0", "liberror-perl", "libgprofng0", "libintl-perl", "libintl-xs-perl", "libmodule-find-perl",
    "libperl5.36", "libproc-processtable-perl", "libsort-naturally-perl", "libterm-readkey-perl", "needrestart",
    "perl", "perl-modules-5.36",
)


K3S_ARM64_UNUSED = (
    "apt-utils", "criu", "curl", "gdisk", "less", "libcurl4", "libnet1", "libnewt0.52", "libnl-3-200",
    "libpopt0", "libprotobuf-c1", "libprotobuf32", "libslang2", "lsb-release", "patch", "python-apt-common",
    "python3-protobuf", "whiptail",
)


def encoded(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def disk_contract(architecture):
    require(architecture in ("amd64", "arm64"), "unsupported architecture")
    fmt = "raw" if architecture == "arm64" else "qcow2"
    return {"contractVersion": "H1/v1", "controlPort": "ai.orka.bridge.control",
            "osDisk": {"role": "os-disk", "format": fmt, "virtualBytes": OS_BYTES, "blockSerial": "bridge-os", "privateWritableCopy": True},
            "stateDisk": {"role": "state-disk", "creation": "create-empty", "format": fmt, "virtualBytes": STATE_BYTES, "filesystem": "ext4", "blockSerial": "bridge-state", "formatOnNewOnly": True}}


def kernel_policy(lock):
    if lock["architecture"] != "arm64":
        return None
    policy = VERSIONS["arm64Kernel"]
    selected = [p for p in lock["packages"] if p["name"] == policy["package"]]
    require(len(selected) == 1 and selected[0]["version"] == policy["version"]
            and selected[0]["sha256"] == policy["packageSha256"], "pinned ARM kernel package required")
    return policy


def verify_os_inputs(lock, *, source):
    validate_lock(lock, production=False)
    files = {group: {a["name"]: checked_file(source, a["path"], a["sha256"]) for a in lock[group]} for group in ("packages", "tools")}
    tools = {t["name"]: t for t in lock["tools"]}
    require({"bridge-guest", "bridge-guest-provenance"} <= tools.keys(), "verified runtime inputs required")
    runtime = json.loads(files["tools"]["bridge-guest-provenance"].read_text())
    binary = files["tools"]["bridge-guest"].read_bytes()
    target, machine = {"amd64": ("x86_64-unknown-linux-musl", 62), "arm64": ("aarch64-unknown-linux-musl", 183)}[lock["architecture"]]
    require(isinstance(runtime, dict) and runtime.get("schemaVersion") == "bridge-guest-binary/v1"
            and runtime.get("sourceCommit") == tools["bridge-guest"]["version"] == tools["bridge-guest-provenance"]["version"]
            and runtime.get("binarySha256") == tools["bridge-guest"]["sha256"] and runtime.get("binaryBytes") == len(binary)
            and runtime.get("target") == target and runtime.get("contractVersion") == "H1/v1" and runtime.get("protocolMajor") == 1,
            "runtime provenance mismatch")
    require(len(binary) >= 64 and binary[:6] == b"\x7fELF\x02\x01" and int.from_bytes(binary[18:20], "little") == machine, "runtime ELF target mismatch")
    return {"base": files["packages"]["debian-base"], **files, "runtime": runtime, "contract": disk_contract(lock["architecture"]),
            "componentCacheVerified": False, "publicationReady": False}


def stage_k3s_host(out, service="bridge-k3s.service"):
    """The K3s units (`service` names the daemon's variant), registry policy and listener filter; Docker's and Debian containerd's units are masked."""
    hashes = {}
    for dest, name in {**K3S_ROOTFS_FILES, "/etc/systemd/system/bridge-k3s.service": service}.items():
        target = out / dest.lstrip("/")
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(Path(__file__).with_name("rootfs") / name, target)
        target.chmod(0o755 if name == "k3s-listeners" else 0o644)
        hashes[dest] = file_hash(target)
    for service in ("docker.service", "docker.socket", "containerd.service"):
        (out / "etc/systemd/system" / service).symlink_to("/dev/null")
    return hashes


def stage_rootfs(lock, *, source, out):
    require(not out.exists() and not out.is_symlink(), "output must not already exist")
    inputs = verify_os_inputs(lock, source=source)
    out.mkdir()
    hashes = {}
    k3s = guest_engine(lock) == "k3s-host"
    for dest, name in ROOTFS_FILES.items():
        if k3s and name in ("daemon-state.conf", "daemon.json", "containerd.toml"):
            continue
        target = out / dest.lstrip("/")
        target.parent.mkdir(parents=True, exist_ok=True)
        data = (Path(__file__).with_name("rootfs") / name).read_bytes()
        if name == "grub" and lock["architecture"] == "arm64":
            data = data.replace(b"console=ttyS0,115200n8", b"console=hvc0")
        target.write_bytes(data)
        target.chmod(0o755 if name == "check-state" or name.startswith("initramfs/") else 0o644)
        hashes[dest] = file_hash(target)
    native = any(t["name"] == "kmx-offline-manifest" for t in lock["tools"])
    target = out / "usr/local/bin/kind"
    target.parent.mkdir(parents=True, exist_ok=True)
    if not native:
        # A native bundle carries kind once, under tools/, and links it like kmx, kubectl and helm.
        shutil.copyfile(inputs["tools"]["kind"], target)
        target.chmod(0o755)
        expected = next(t["sha256"] for t in lock["tools"] if t["name"] == "kind")
        require(file_hash(target) == expected, "kind changed during staging")
    for name, dest in (("bridge-guest", "usr/lib/bridge/bridge-guest"), ("bridge-guest-provenance", "usr/share/doc/bridge-guest/provenance.json")):
        target = out / dest
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(inputs["tools"][name], target)
        expected = next(t["sha256"] for t in lock["tools"] if t["name"] == name)
        require(file_hash(target) == expected, "runtime changed during staging")
        target.chmod(0o755 if name == "bridge-guest" else 0o644)
        hashes["/" + dest] = expected
    for name in ("LICENSE", "NOTICE.md"):
        target = out / "usr/share/doc/bridge-guest" / name
        shutil.copyfile(Path(__file__).resolve().parents[2] / name, target)
        target.chmod(0o644)
        hashes["/usr/share/doc/bridge-guest/" + name] = file_hash(target)
    for dest in ("var/lib/bridge", "var/lib/docker", "var/lib/containerd"):
        (out / dest).mkdir(parents=True, exist_ok=True)
    (out / "etc/machine-id").write_bytes(b"")
    enabled = out / "etc/systemd/system/multi-user.target.wants"
    enabled.mkdir(parents=True)
    (enabled / "bridge-guest.service").symlink_to("../bridge-guest.service")
    if native:
        bundle = out / 'opt/bridge/bundle'
        hashes.update({'/opt/bridge/bundle/' + name: digest for name, digest in stage_bundle(lock, source=source, out=bundle).items()})
        modules = out / 'opt/bridge/guest'
        modules.mkdir(parents=True)
        files = ('lifecycle.py', 'lock.py', 'cache.py', 'versions.json')
        if k3s:
            files += ('k3s_host.py', 'k3s-versions.json')
            archive = next(t for t in load_lock(bundle / 'inputs.json')['tools'] if t['name'] == 'k3s-airgap')
            hashes.update(stage_k3s_host(out, guest_lock.airgap_service(guest_lock.k3s_policy(), lock['architecture'], archive)))
            check_airgap_service(archive, (out / 'etc/systemd/system/bridge-k3s.service').read_bytes(), (bundle / archive['path']).stat().st_size)
        for name in files:
            target = modules / name
            shutil.copyfile(Path(__file__).with_name(name), target)
            target.chmod(0o644)
            hashes['/opt/bridge/guest/' + name] = file_hash(target)
        # Each boot hashes these bundle copies before running anything, so the hashed bytes are the ones run.
        for name in guest_tool_names(lock):
            (out / 'usr/local/bin' / name).symlink_to('/opt/bridge/bundle/tools/' + name)
        unit = out / 'etc/systemd/system/bridge-infrastructure.service'
        if not k3s:
            shutil.copyfile(Path(__file__).with_name('rootfs') / unit.name, unit)
            unit.chmod(0o644)
            hashes['/etc/systemd/system/' + unit.name] = file_hash(unit)
        (enabled / unit.name).symlink_to('../' + unit.name)
    result = {"rootfsStaged": True, "diskBuilt": False, "bootVerified": False, "publicationReady": False, "files": hashes}
    if k3s:
        # Staging rewrites paths and archive checksums, so packaging needs the runtime lock itself to check it.
        result["stagedLock"] = load_lock(out / "opt/bridge/bundle/inputs.json")
    return result


def run(argv):
    return subprocess.run([str(x) for x in argv], check=True, capture_output=True, text=True).stdout.strip()


def image_info(path):
    info = json.loads(run(["qemu-img", "info", "--output=json", path]))
    require(info["format"] in ("raw", "qcow2"), "unsupported disk format")
    require(not info.get("backing-filename") and not info.get("full-backing-filename"), "backing file is not allowed")
    require(not info.get("format-specific", {}).get("data", {}).get("data-file"), "external data file is not allowed")
    return info


def rootfs_archive(overlay, target):
    # Never carry a non-root builder's uid or restrictive umask into /etc,/usr.
    with tarfile.open(target, "w", format=tarfile.PAX_FORMAT) as tar:
        for path in sorted(overlay.rglob("*")):
            info = tar.gettarinfo(str(path), arcname=str(path.relative_to(overlay)))
            info.uid = info.gid = info.mtime = 0
            info.uname = info.gname = ""
            if info.isdir():
                info.mode = 0o755
                tar.addfile(info)
            else:
                if info.issym():
                    tar.addfile(info)
                    continue
                require(info.isfile(), "unexpected rootfs entry")
                with path.open("rb") as stream:
                    tar.addfile(info, stream)


def root_esp(filesystems, root):
    found = dict(line.split(": ", 1) for line in filesystems)
    esp = [path for path, kind in found.items() if kind == "vfat"]
    require(len(esp) == 1, "expected one EFI system partition")
    require(found.get(root) == "ext4", "selected Debian root must be ext4")
    require({path for path, kind in found.items() if kind != "unknown"} == {root, esp[0]}, "extra base filesystems are unsupported")
    return esp[0]


def stage_package(source, target, expected):
    shutil.copyfile(source, target)
    require(file_hash(target) == expected, "package changed during staging")


def include_package(lock, name):
    if name == "debian-base":
        return False
    return guest_engine(lock) == "kind" or name not in {"containerd", "docker.io", "runc"}


def customize_commands(packages, architecture, *, k3s=False):
    target = "x86_64-efi" if architecture == "amd64" else "arm64-efi"
    commands = ["mkdir /var/cache/bridge-packages"]
    commands += ["upload " + str(p) + ":/var/cache/bridge-packages/" + p.name for p in packages]
    commands += [
        "run-command printf '#!/bin/sh\\nexit 101\\n' > /usr/sbin/policy-rc.d; chmod 755 /usr/sbin/policy-rc.d",
        "run-command DEBIAN_FRONTEND=noninteractive dpkg --force-confold -i /var/cache/bridge-packages/*.deb",
    ]
    unused = UNUSED_PACKAGES
    if architecture == "arm64":
        unused += ARM64_UNUSED_PACKAGES
        if k3s:
            unused += K3S_ARM64_UNUSED
        kernel = VERSIONS["arm64Kernel"]
        obsolete = ("linux-image-arm64", "linux-image-6.1.0-54-arm64")
        require(kernel["package"] not in obsolete, "cannot purge the selected ARM kernel")
        release = kernel["release"]
        commands.append(
            "run-command test -s /boot/initrd.img-" + release
            + " && test -s /lib/modules/" + release + "/modules.dep"
            + " && echo '" + kernel["kernelSha256"] + "  /boot/vmlinuz-" + release + "' | sha256sum -c -"
            + " && DEBIAN_FRONTEND=noninteractive dpkg --purge " + " ".join(obsolete)
        )
    commands += [
        # sudo's pre-removal script refuses when root has no password unless told the removal is intended.
        "run-command DEBIAN_FRONTEND=noninteractive SUDO_FORCE_REMOVE=yes dpkg --purge " + " ".join(unused),
        "run-command rm /usr/sbin/policy-rc.d; rm -rf /var/cache/bridge-packages",
        "run-command " + UNREAD_PATHS,
        "run-command systemctl mask cloud-init-main.service cloud-init-network.service cloud-init.service cloud-init-local.service cloud-config.service cloud-final.service ssh.service ssh.socket serial-getty@.service getty@.service swap.target systemd-hibernate.service systemd-hybrid-sleep.service systemd-coredump.socket systemd-machine-id-commit.service systemd-suspend-then-hibernate.service",
        "run-command sed -i '/[[:space:]]swap[[:space:]]/d' /etc/fstab; : > /etc/machine-id; rm -f /var/lib/dbus/machine-id /var/lib/systemd/random-seed /etc/ssh/ssh_host_*",
        "touch /etc/growroot-disabled",
        "run-command update-initramfs -u -k all",
        "run-command grub-install --target=" + target + " --efi-directory=/boot/efi --removable --no-nvram",
        "run-command update-grub",
    ]
    if k3s and architecture == "arm64":
        commands += [
            r"run-command find /usr/share/doc -type f \( -name 'changelog*.gz' -o -name 'NEWS*.gz' \) -delete",
            "run-command find /usr/lib/udev/hwdb.d -type f -name '*.hwdb' -delete && rm -f /usr/lib/udev/hwdb.bin",
            "run-command find /usr/lib/grub/arm64-efi -type f -delete",
            "run-command dpkg --audit > /run/bridge-dpkg-audit && test ! -s /run/bridge-dpkg-audit",
        ]
    return commands


def trim_free_space(raw, root):
    """Discard the root filesystem's free blocks so deleted package files and old initrds do not ship.

    Assembly writes and deletes files (the uploaded packages, the base's documentation, replaced
    initrds); their blocks stay in the raw disk until discarded. fstrim punches them out of the raw
    file, so qemu-img and the package's compressor see holes instead of stale bytes."""
    run(["guestfish", "--", "add-drive", raw, "format:raw", "discard:enable", ":", "run", ":", "mount", root, "/", ":", "fstrim", "/"])


def build(lock, out, *, source):
    out = out.absolute()
    inputs = verify_os_inputs(lock, source=source)
    kernel_policy(lock)
    require({"x86_64": "amd64", "aarch64": "arm64"}.get(platform.machine()) == lock["architecture"], "native architecture builder required")
    require(not out.exists() and not out.is_symlink(), "output must not already exist")
    selected = {t["name"]: t for t in lock["tools"]}
    builder_tools = {}
    for name in ("qemu-img", "guestfish", "virt-resize", "virt-customize"):
        found = shutil.which(name)
        if name not in selected or found is None:
            raise ValueError("missing pinned builder tool: " + name)
        executable = Path(found)
        require(file_hash(executable) == selected[name]["sha256"], "builder tool checksum mismatch: " + name)
        version = run([name, "--version"])
        require(version == selected[name]["version"], "builder tool version mismatch: " + name)
        builder_tools[name] = {"sha256": selected[name]["sha256"], "version": version}
    expected_packages = {p["name"]: p["sha256"] for p in lock["packages"]}
    out.mkdir()
    snapshot = out / "base.input"
    stage_package(inputs["base"], snapshot, expected_packages["debian-base"])
    snapshot.chmod(0o444)
    inputs["base"] = snapshot
    base_info = image_info(snapshot)
    require(base_info["virtual-size"] <= OS_BYTES, "base exceeds OS capacity")
    # Reject initialized installations rather than attempting to sanitize one.
    protected = ("/etc/kubernetes", "/var/lib/kubelet", "/var/lib/bridge")
    if guest_engine(lock) == "k3s-host":
        protected += ("/var/lib/rancher/k3s", "/etc/rancher", "/etc/cni/net.d", "/var/lib/cni")
    for path in protected:
        require(run(["guestfish", "--ro", "-a", inputs["base"], "-i", "is-dir", path]) == "false", "base contains installation state")
    root = run(["guestfish", "--ro", "-a", inputs["base"], "run", ":", "inspect-os"]).splitlines()
    require(len(root) == 1 and root[0].startswith("/dev/"), "expected one Linux root filesystem")
    with tempfile.TemporaryDirectory(prefix="bridge-assembly-") as temp:
        stage = Path(temp)
        overlay = stage_rootfs(lock, source=source, out=stage / "rootfs")
        rootfs_archive(stage / "rootfs", stage / "rootfs.tar")
        packages = []
        for index, (name, path) in enumerate(inputs["packages"].items()):
            if include_package(lock, name):
                copied = stage / ("package-" + str(index) + ".deb")
                stage_package(path, copied, expected_packages[name])
                packages.append(copied)
        require(packages, "offline OS package closure is required")
        raw = out / "os.raw"
        run(["qemu-img", "create", "-f", "raw", raw, str(OS_BYTES)])
        run(["virt-resize", "--format", base_info["format"], "--output-format", "raw", "--expand", root[0], inputs["base"], raw])
        # virt-resize can renumber GPT slots and replace PARTUUIDs. Bind the
        # guest's fstab to copied filesystem UUIDs, including its actual ESP.
        new_root = run(["guestfish", "--ro", "-a", raw, "run", ":", "inspect-os"])
        filesystems = run(["guestfish", "--ro", "-a", raw, "run", ":", "list-filesystems"]).splitlines()
        esp = root_esp(filesystems, new_root)
        root_uuid = run(["guestfish", "--ro", "-a", raw, "run", ":", "vfs-uuid", new_root])
        esp_uuid = run(["guestfish", "--ro", "-a", raw, "run", ":", "vfs-uuid", esp])
        fstab = "UUID=" + root_uuid + " / ext4 defaults 0 1\\nUUID=" + esp_uuid + " /boot/efi vfat defaults 0 0\\n"
        run(["guestfish", "-a", raw, "-m", new_root, "write", "/etc/fstab", fstab.replace("\\n", "\n")])
        run(["guestfish", "-a", raw, "-i", "tar-in", stage / "rootfs.tar", "/"])
        commands = stage / "commands"
        commands.write_text("\n".join(customize_commands(packages, lock["architecture"], k3s=guest_engine(lock) == "k3s-host")) + "\n")
        run(["virt-customize", "--no-network", "--format", "raw", "-a", raw, "--commands-from-file", commands])
    efi = "BOOTAA64.EFI" if lock["architecture"] == "arm64" else "BOOTX64.EFI"
    require(run(["guestfish", "--ro", "-a", raw, "-i", "is-file", "/boot/efi/EFI/BOOT/" + efi]) == "true", "missing removable EFI loader")
    trim_free_space(raw, new_root)
    payload = raw
    if lock["architecture"] == "amd64":
        payload = out / "os.qcow2"
        run(["qemu-img", "convert", "-f", "raw", "-O", "qcow2", raw, payload])
        raw.unlink()
    require(image_info(payload)["virtual-size"] == OS_BYTES, "wrong OS capacity")
    snapshot.unlink()
    result = {"schemaVersion": "bridge-guest-build/v1", "architecture": lock["architecture"], "contract": inputs["contract"],
              "inputSha256": hashlib.sha256(encoded(lock)).hexdigest(), "builderTools": builder_tools, "runtime": inputs["runtime"],
              "recipeFiles": {"build.py": file_hash(Path(__file__)), "offline.py": file_hash(Path(__file__).with_name('offline.py')), "lock.py": file_hash(Path(__file__).with_name("lock.py")), **overlay["files"]},
              "payload": payload.name, "sha256": file_hash(payload), "fileBytes": payload.stat().st_size,
              "allocatedBytes": payload.stat().st_blocks * 512, "componentCacheVerified": False, "bootVerified": False, "publicationReady": False}
    if "stagedLock" in overlay:
        result["stagedLock"] = overlay["stagedLock"]
    pending = out / "build.json.partial"
    pending.write_bytes(encoded(result) + b"\n")
    pending.replace(out / "build.json")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lock", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    try:
        build(load_lock(args.lock), args.out, source=args.lock.resolve().parent)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        print("guest build: " + str(error) + "\n" + (getattr(error, "stderr", "") or ""), file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
