#!/usr/bin/env bash
# Builds the macOS installer package (docs/TASKS.md T21.4), one per architecture, from a
# toolchain that `cargo xtask dist` staged: build.sh <staged dir> <output dir>.
#
# Signing is optional: with APPLE_APP_IDENTITY ("Developer ID Application: ...") the
# executables are signed, and with APPLE_INSTALLER_IDENTITY ("Developer ID Installer:
# ...") the package is (T21.6).
set -euo pipefail
stage="$(cd "$1" && pwd)"
mkdir -p "$2"
out="$(cd "$2" && pwd)"
here="$(cd "$(dirname "$0")" && pwd)"
name="$(basename "$stage")"
version="$(echo "$name" | sed -E 's/^lynx-([^-]+)-.*/\1/')"
case "$name" in
*x86_64*) arch=x86_64 ;;
*aarch64*) arch=arm64 ;;
*) echo "build.sh: unknown architecture in $name" >&2; exit 1 ;;
esac
work="$(mktemp -d)"
trap 'status=$?; rm -rf "$work"; exit $status' EXIT

root="$work/root/usr/local/lynx"
mkdir -p "$root"
cp -R "$stage/bin" "$stage/lib" "$stage/share" "$root/"
cp "$here/uninstall.sh" "$root/uninstall.sh"
chmod 755 "$root/uninstall.sh" "$root/bin/"*
if [ -n "${APPLE_APP_IDENTITY:-}" ]; then
    codesign --force --timestamp --options runtime --sign "$APPLE_APP_IDENTITY" "$root/bin/lynxc" "$root/bin/den" "$root/bin/lynx-lsp" "$root/bin/lynxup"
fi

pkgbuild --root "$work/root" --install-location / --scripts "$here/scripts" \
    --identifier dev.lynx.toolchain --version "$version" "$work/lynx.pkg"
sed -e "s/@VERSION@/$version/g" -e "s/@ARCH@/$arch/g" "$here/distribution.xml" >"$work/distribution.xml"
package="$out/lynx-$version-macos-$arch.pkg"
sign=()
if [ -n "${APPLE_INSTALLER_IDENTITY:-}" ]; then
    sign=(--sign "$APPLE_INSTALLER_IDENTITY" --timestamp)
fi
productbuild --distribution "$work/distribution.xml" --package-path "$work" ${sign[@]+"${sign[@]}"} "$package"
echo "$package"
