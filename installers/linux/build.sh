#!/usr/bin/env bash
# Builds the Linux packages (docs/TASKS.md T21.5) from a toolchain that `cargo xtask dist`
# staged: build.sh <staged dir> <output dir>. Needs nfpm.
set -euo pipefail
STAGE="$(cd "$1" && pwd)"
# Git Bash on Windows (for trying the config there): nfpm needs a Windows path.
command -v cygpath >/dev/null && STAGE="$(cygpath -m "$STAGE")"
mkdir -p "$2"
out="$(cd "$2" && pwd)"
name="$(basename "$STAGE")"
VERSION="$(echo "$name" | sed -E 's/^lynx-([^-]+)-.*/\1/')"
case "$name" in
*x86_64*) ARCH=amd64 ;;
*aarch64*) ARCH=arm64 ;;
*) echo "build.sh: unknown architecture in $name" >&2; exit 1 ;;
esac
config="$(mktemp)"
trap 'status=$?; rm -f "$config"; exit $status' EXIT
sed -e "s|\${STAGE}|$STAGE|g" -e "s|\${VERSION}|$VERSION|g" -e "s|\${ARCH}|$ARCH|g" \
    "$(dirname "$0")/nfpm.yaml" >"$config"
for packager in deb rpm apk archlinux; do
    nfpm package --config "$config" --packager "$packager" --target "$out/"
done
ls "$out"
