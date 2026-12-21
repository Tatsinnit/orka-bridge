import tempfile
import unittest
from pathlib import Path

from check import COMMON, REQUIRED, check
from verify import DRIVERS, verify


class KernelTests(unittest.TestCase):
    def config(self, arch):
        values = ["CONFIG_" + key + "=y" for key in sorted(COMMON | REQUIRED[arch])]
        values.extend((f'CONFIG_LOCALVERSION="-bridge-{arch}"', 'CONFIG_LSM="landlock,yama,apparmor"'))
        return "\n".join(values)

    def test_uefi_arm64_and_direct_amd64(self):
        arm = b"MZ" + bytes(54) + b"ARM\x64"
        amd = bytes(510) + b"\x55\xaa\0\0HdrS"
        for arch, image, wrong in (("amd64", amd, arm), ("arm64", arm, amd)):
            with self.subTest(arch=arch):
                config = self.config(arch)
                check(arch, config, image)
                for data in (b"", wrong, image[:-1]):
                    with self.assertRaises(ValueError):
                        check(arch, config, data)
        with self.assertRaises(ValueError):
            check("arm64", self.config("arm64"), bytes(2) + arm[2:])

    def test_no_missing_or_modular_dependencies(self):
        for arch in REQUIRED:
            config = self.config(arch)
            for key in COMMON | REQUIRED[arch]:
                with self.subTest(arch=arch, key=key), self.assertRaises(ValueError):
                    check(arch, config.replace("CONFIG_" + key + "=y", "CONFIG_" + key + "=m"))
            with self.assertRaises(ValueError):
                check(arch, config + "\nCONFIG_MODULES=y")

    def test_source_is_pinned(self):
        pin = Path(__file__).with_name("source.sha256").read_text()
        self.assertRegex(pin, r"^[0-9a-f]{64}  linux-6\.12\.[0-9]+\.tar\.xz\n$")

    def test_release_and_default_lsm(self):
        for arch in REQUIRED:
            config = self.config(arch)
            for bad in (config.replace("-bridge-" + arch, "-bridge"),
                        config.replace("apparmor", "other"), config.replace("yama,", "")):
                with self.assertRaises(ValueError):
                    check(arch, bad)

    def test_guest_boot_asset_contract(self):
        pin = Path(__file__).with_name("source.sha256").read_text().split()[1]
        version = pin.removeprefix("linux-").removesuffix(".tar.xz")
        for arch in REQUIRED:
            with self.subTest(arch=arch), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                release = f"{version}-bridge-{arch}"
                (root / "release").write_text(release + "\n")
                (root / "config").write_text(self.config(arch))
                image = bytearray(4096)
                if arch == "arm64":
                    image[:2] = b"MZ"
                    image[56:60] = b"ARM\x64"
                else:
                    image[510:518] = b"\x55\xaa\0\0HdrS"
                (root / "os.kernel").write_bytes(image)
                modules = root / "lib/modules" / release
                modules.mkdir(parents=True)
                (modules / "modules.builtin").write_text("".join(f"kernel/{driver}.ko\n" for driver in DRIVERS))
                (modules / "modules.builtin.bin").write_bytes(b"index")
                (modules / "modules.dep").touch()
                verify(arch, root)
                (modules / "modules.dep").write_text("extra.ko:\n")
                with self.assertRaisesRegex(ValueError, "invalid built-in module index"):
                    verify(arch, root)
                (modules / "modules.dep").unlink()
                with self.assertRaisesRegex(ValueError, "missing module metadata"):
                    verify(arch, root)
                (root / "release").write_text(version + "-bridge\n")
                with self.assertRaisesRegex(ValueError, "kernel release"):
                    verify(arch, root)
