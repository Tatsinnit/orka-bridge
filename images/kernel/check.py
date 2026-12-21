import re
import sys
from pathlib import Path

REQUIRED = {
    "arm64": {"ARM64", "ARM64_4K_PAGES", "EFI_STUB", "ARM_GIC_V3", "PCI_HOST_GENERIC", "ACPI", "SERIAL_AMBA_PL011_CONSOLE"},
    "amd64": {"X86_64", "ACPI", "SERIAL_8250_CONSOLE"},
}
COMMON = set("""
64BIT SMP EFI EFI_PARTITION VIRTIO_BLK VIRTIO_CONSOLE VIRTIO_NET VIRTIO_PCI VIRTIO_VSOCKETS
HW_RANDOM_VIRTIO HVC_DRIVER ISO9660_FS VFAT_FS PROC_FS SYSFS BINFMT_ELF BINFMT_SCRIPT
EXT4_FS OVERLAY_FS BLK_DEV_INITRD DEVTMPFS TMPFS RD_GZIP RD_ZSTD RD_XZ
CGROUP_SCHED CFS_BANDWIDTH CPUSETS CGROUP_DEVICE NETFILTER_XT_NAT NETFILTER_XT_MARK
NETFILTER_XT_MATCH_ADDRTYPE NETFILTER_XT_MATCH_COMMENT NETFILTER_XT_MATCH_STATISTIC
IP_SET_HASH_IP IP_SET_HASH_NET IP_SET_HASH_NETPORT NF_TABLES_INET NFT_CT NFT_MASQ
IP_NF_FILTER IP_NF_NAT NETFILTER_XT_SET IP6_NF_FILTER IP6_NF_NAT
VETH BRIDGE BRIDGE_NETFILTER VXLAN CGROUPS CGROUP_BPF CGROUP_PIDS MEMCG USER_NS NET_NS
PID_NS IPC_NS UTS_NS BPF_SYSCALL NF_TABLES NFT_COMPAT NF_CONNTRACK NF_NAT IP_SET
NETFILTER_XT_MATCH_CONNTRACK NETFILTER_XT_TARGET_MASQUERADE
SECCOMP_FILTER STACKPROTECTOR_STRONG RANDOMIZE_BASE HARDENED_USERCOPY STRICT_KERNEL_RWX
SECURITY_APPARMOR SECURITY_YAMA SECURITY_LANDLOCK
""".split())


def check(architecture, config, image=None):
    enabled = {line[7:-2] for line in config.splitlines() if line.startswith("CONFIG_") and line.endswith("=y")}
    missing = (REQUIRED[architecture] | COMMON) - enabled
    if missing or "MODULES" in enabled:
        raise ValueError(f"unsupported kernel config, missing {sorted(missing)}, modules enabled {'MODULES' in enabled}")
    if re.findall(r'^CONFIG_LOCALVERSION="(.*)"$', config, re.M) != ["-bridge-" + architecture]:
        raise ValueError("wrong Bridge kernel release suffix")
    lsm = re.findall(r'^CONFIG_LSM="(.*)"$', config, re.M)
    if len(lsm) != 1 or not {"apparmor", "landlock", "yama"} <= set(lsm[0].split(",")):
        raise ValueError("missing required Linux security modules")
    if image is None:
        return
    if architecture == "arm64":
        good = image[:2] == b"MZ" and image[0x38:0x3c] == b"ARM\x64"
    else:
        good = image[0x1fe:0x200] == b"\x55\xaa" and image[0x202:0x206] == b"HdrS"
    if not good:
        raise ValueError("kernel boot format mismatch")


if __name__ == "__main__":
    check(sys.argv[1], Path(sys.argv[2]).read_text(), Path(sys.argv[3]).read_bytes() if len(sys.argv) == 4 else None)
