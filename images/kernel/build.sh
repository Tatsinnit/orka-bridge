#!/usr/bin/env bash
set -euo pipefail
test "$#" = 3
recipe=$(cd "$(dirname "$0")" && pwd)
case "$1" in
  arm64) arch=arm64; target=Image; config=defconfig; prefix=aarch64-linux-gnu- ;;
  amd64) arch=x86; target=bzImage; config=x86_64_defconfig; prefix=x86_64-linux-gnu- ;;
  *) echo "Unsupported guest architecture" >&2; exit 2 ;;
esac
source_path=$(realpath "$2")
out=$(realpath -m "$3")
test ! -e "$out"
read -r digest name < "$recipe/source.sha256"
test "$(basename "$source_path")" = "$name"
test "$(sha256sum "$source_path" | cut -c1-64)" = "$digest"
temp=$(mktemp -d)
trap 'rm -rf -- "$temp"' EXIT
mkdir "$temp/linux" "$temp/obj" "$temp/artifact"
tar --extract --xz --file="$source_path" --strip-components=1 --directory="$temp/linux" --no-same-owner
cd "$temp/linux"
export LC_ALL=C
export KBUILD_BUILD_USER=bridge KBUILD_BUILD_HOST=builder KBUILD_BUILD_VERSION=1
export SOURCE_DATE_EPOCH=$(stat -c %Y Makefile)
export KBUILD_BUILD_TIMESTAMP=$(date -u -d "@$SOURCE_DATE_EPOCH" '+%a %b %e %T UTC %Y')
export ARCH=$arch CROSS_COMPILE=$prefix LOCALVERSION=
obj=$temp/obj
make O="$obj" "$config"
sed -i -E 's/^(CONFIG_[A-Z0-9_]+)=m$/# \1 is not set/' "$obj/.config"
if [[ $arch = arm64 ]]; then
  sed -i -E 's/^(CONFIG_ARCH_[A-Z0-9_]+)=y$/# \1 is not set/' "$obj/.config"
fi
scripts/kconfig/merge_config.sh -m -O "$obj" "$obj/.config" "$recipe/common.config" "$recipe/$1.config"
make O="$obj" olddefconfig
python3 "$recipe/check.py" "$1" "$obj/.config"
make O="$obj" -j"${JOBS:-4}" "$target"
artifact=$temp/artifact
cp "$obj/arch/$arch/boot/$target" "$artifact/os.kernel"
cp "$obj/.config" "$artifact/config"
python3 "$recipe/check.py" "$1" "$artifact/config" "$artifact/os.kernel"
release=$(cat "$obj/include/config/kernel.release")
version=${name#linux-}
test "$release" = "${version%.tar.xz}-bridge-$1"
printf '%s\n' "$release" > "$artifact/release"
modules=$artifact/lib/modules/$release
mkdir -p "$modules" "$temp/depmod"
cp "$obj/modules.builtin" "$obj/modules.builtin.modinfo" "$modules/"
: > "$modules/modules.order"
depmod -C "$temp/depmod" -b "$artifact" "$release"
test -s "$modules/modules.builtin"
test -s "$modules/modules.builtin.bin"
test -f "$modules/modules.dep"
test ! -s "$modules/modules.dep"
cp "$source_path" "$artifact/$name"
cp "$recipe"/{source.sha256,build.sh,check.py,common.config,arm64.config,amd64.config,README.md} "$artifact/"
cp COPYING "$artifact/"
cp -R LICENSES "$artifact/"
"${prefix}gcc" --version >"$artifact/compiler"
"${prefix}ld" --version >>"$artifact/compiler"
cd "$artifact"
find . -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum > "$temp/SHA256SUMS"
mv "$temp/SHA256SUMS" .
sha256sum -c SHA256SUMS
mkdir -p "$(dirname "$out")"
mv -T "$artifact" "$out"
