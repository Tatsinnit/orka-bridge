import re
import sys
import tarfile
import tempfile
from pathlib import Path

from check import check

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from guest.boot_assets import kernel_format
from guest.boot_inspect import DRIVERS, module_identity


def verify(architecture, artifact):
    version = Path(__file__).with_name("source.sha256").read_text().split()[1]
    version = version.removeprefix("linux-").removesuffix(".tar.xz")
    release = (artifact / "release").read_text().strip()
    if release != f"{version}-bridge-{architecture}" or not re.fullmatch(r"[A-Za-z0-9._+-]{1,96}", release):
        raise ValueError("unsupported Bridge kernel release")
    kernel = artifact / "os.kernel"
    config = (artifact / "config").read_text()
    check(architecture, config, kernel.read_bytes())
    kernel_format(kernel, architecture)
    for symbol in DRIVERS.values():
        if re.findall(r"^CONFIG_" + symbol + r"=([ym])$", config, re.M) != ["y"]:
            raise ValueError("expected built-in Bridge driver " + symbol)
    modules = artifact / "lib/modules" / release
    with tempfile.TemporaryDirectory() as tmp:
        archive = Path(tmp) / "modules.tar"
        with tarfile.open(archive, "w") as tar:
            tar.add(modules, arcname=".")
        rows = module_identity(archive)
    if any(name.endswith(".ko") or ".ko." in name for name, _, _ in rows):
        raise ValueError("loadable module in built-in kernel")
    if (modules / "modules.dep").stat().st_size or not (modules / "modules.builtin.bin").stat().st_size:
        raise ValueError("invalid built-in module index")
    builtins = {Path(row).stem.replace("-", "_") for row in (modules / "modules.builtin").read_text().splitlines()}
    if not set(DRIVERS) <= builtins:
        raise ValueError("missing built-in driver metadata")


if __name__ == "__main__":
    verify(sys.argv[1], Path(sys.argv[2]))
