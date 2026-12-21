# Bridge kernel candidates

Build Linux for the existing Apple silicon UEFI path and the Windows x64 QEMU direct boot path. This step creates test inputs. The default guest builder still requires its approved Debian kernel. A candidate must pass integration and release review before replacing that pin.

Use a clean Linux builder with make, GCC, binutils, flex, bison, bc, libssl-dev, libelf-dev, Python 3, kmod and xz-utils. The target compiler prefixes are aarch64-linux-gnu- and x86_64-linux-gnu-. On Debian or Ubuntu install the corresponding cross toolchain for the non-native architecture. The build never runs the downloaded kernel. Use a new output directory for each architecture.

```sh
cd images/kernel
python3 -B -m unittest discover
source_file=$(cut -d ' ' -f 3 source.sha256)
curl --proto '=https' --fail --silent --show-error --retry 3 "https://cdn.kernel.org/pub/linux/kernel/v6.x/$source_file" -o "$source_file"
sha256sum --check --strict source.sha256
bash build.sh arm64 "$source_file" kernel-arm64
bash build.sh amd64 "$source_file" kernel-amd64
python3 -B verify.py arm64 kernel-arm64
python3 -B verify.py amd64 kernel-amd64
```

The script rechecks the pin before extraction. It starts from the architecture default, removes loadable modules, merges the fragments and checks the resolved configuration before compiling. The build checks boot signatures and requires a matching release suffix, either `-bridge-arm64` or `-bridge-amd64`. The verifier runs Bridge’s kernel format and module inventory readers against the candidate. The six Bridge drivers and the initramfs hook’s ISO filesystem are built in.

For integration, pin the approved candidate and install `os.kernel` as `/boot/vmlinuz-<release>`, `config` as `/boot/config-<release>` and the matching `lib/modules/<release>` tree. Generate the initramfs with the normal Bridge hooks and select that kernel and initrd in GRUB. The builder must check the candidate’s pinned hashes and populated `modules.builtin` and `modules.builtin.bin`. Without loadable modules, depmod writes an empty `modules.dep`. The existing Debian profile retains its package and module checks. Host disk verification, network policy, model routing and suspend tests require the actual Bridge guest.

The CI artifact contains the matching upstream source archive, COPYING, LICENSES, resolved config, fragments, recipe, toolchain identifiers, kernel release and digests. Keep the matching source and build instructions available for as long as the binary is distributed. The seven-day CI artifact is temporary. Do not publish the kernel from it alone.

For patch updates, review the 6.12 stable changelog, authenticate the [upstream archive and checksums](https://cdn.kernel.org/pub/linux/kernel/v6.x/), update source.sha256, rebuild both targets and repeat the guest qualification. Keep the previous approved kernel available for fallback. Do not infer guest compatibility from a matching file header.

For a local boot check install qemu-system-arm, qemu-system-x86, qemu-efi-aarch64, cpio, gzip and static libc headers for the target. Run `bash smoke.sh arm64 kernel-arm64` and `bash smoke.sh amd64 kernel-amd64` from this directory. The scripts use software emulation, a minimal temporary initramfs, no network, two blank VirtIO disks, an isolated NIC, an entropy device and the named Bridge control port. The ARM64 run must observe EFI on hvc0 and the AMD64 run must boot directly on ttyS0. Both check AppArmor, cgroup v2 and an overlay mount. These checks never use a Bridge workspace.
