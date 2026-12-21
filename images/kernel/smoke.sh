#!/usr/bin/env bash
set -euo pipefail
test "$#" = 2
recipe=$(cd "$(dirname "$0")" && pwd)
artifact=$(realpath "$2")
(cd "$artifact" && sha256sum -c --quiet SHA256SUMS)
case "$1" in
  arm64)
    cc=aarch64-linux-gnu-gcc
    qemu=(qemu-system-aarch64 -M virt -cpu cortex-a72 -bios /usr/share/qemu-efi-aarch64/QEMU_EFI.fd)
    tty=hvc0
    serial=(-chardev stdio,id=diagnostic -device virtconsole,chardev=diagnostic,nr=0)
    machine=aarch64
    efi=1 ;;
  amd64)
    cc=x86_64-linux-gnu-gcc
    qemu=(qemu-system-x86_64 -M q35 -cpu max)
    tty=ttyS0,115200n8
    serial=(-serial stdio)
    machine=x86_64
    efi=0 ;;
  *) exit 2 ;;
esac
temp=$(mktemp -d)
trap 'rm -rf -- "$temp"' EXIT
cd "$temp"
mkdir -p initrd/{dev,sys,proc,cgroup,layers,merged}
"$cc" -static -Os -s "$recipe/smoke.c" -o initrd/init
(cd initrd && find . -print0 | cpio --quiet -o --null --format=newc --owner=0:0) | gzip -n > initrd.gz
truncate -s 16M os.raw state.raw
timeout 100s "${qemu[@]}" -accel tcg -smp 2 -m 768M -nodefaults -no-reboot -display none -no-user-config \
  -drive if=none,file=os.raw,id=os,format=raw -device virtio-blk-pci,drive=os,serial=bridge-os \
  -drive if=none,file=state.raw,id=state,format=raw -device virtio-blk-pci,drive=state,serial=bridge-state \
  -netdev hubport,id=offline,hubid=0 -device virtio-net-pci,netdev=offline,romfile= -device virtio-rng-pci \
  -device virtio-serial-pci "${serial[@]}" -chardev null,id=control -device virtserialport,chardev=control,name=ai.orka.bridge.control,nr=1 \
  -kernel "$artifact/os.kernel" -initrd initrd.gz -append "console=$tty noresume panic=1" | tee boot.log
grep -F "BRIDGE_BOOT_OK $machine $(cat "$artifact/release") efi=$efi virtio=ok runtime=ok" boot.log
