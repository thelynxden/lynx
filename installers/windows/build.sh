#!/usr/bin/env bash
# Builds the Windows installer (docs/TASKS.md T21.3) from a toolchain that
# `cargo xtask dist` staged: build.sh <staged dir> <x64|arm64> <output dir>.
# Needs makensis; downloads the EnVar plugin and checks it against a pinned hash.
set -euo pipefail
stage="$(cd "$1" && pwd)"
arch="$2"
mkdir -p "$3"
out="$(cd "$3" && pwd)"
here="$(cd "$(dirname "$0")" && pwd)"
version="$(basename "$stage" | sed -E 's/^lynx-([^-]+)-.*/\1/')"

envar_url="https://nsis.sourceforge.io/mediawiki/images/7/7f/EnVar_plugin.zip"
envar_sha256="e9aa92de351345ed82795251d838f1ae9041ba35af9d381a5780c7843b01f56a"
envar="${RUNNER_TEMP:-${TMPDIR:-/tmp}}/lynx-envar"
if [ ! -f "$envar/Plugins/x86-unicode/EnVar.dll" ]; then
    rm -rf "$envar" && mkdir -p "$envar"
    curl -fsSL -o "$envar/EnVar.zip" "$envar_url"
    echo "$envar_sha256  $envar/EnVar.zip" | sha256sum -c -
    # Git Bash on the CI runners has no unzip; PowerShell can extract it.
    if command -v unzip >/dev/null; then
        unzip -q "$envar/EnVar.zip" -d "$envar"
    else
        powershell -NoProfile -Command "Expand-Archive -Force -Path '$(cygpath -w "$envar/EnVar.zip")' -DestinationPath '$(cygpath -w "$envar")'"
    fi
fi

win() { cygpath -w "$1" 2>/dev/null || echo "$1"; }
setup="$out/lynx-$version-windows-$arch-setup.exe"
# LYNX_SIGN_COMMAND, as for `cargo xtask dist`, signs the uninstaller and setup (T21.6).
sign=()
if [ -n "${LYNX_SIGN_COMMAND:-}" ]; then
    sign=(-DSIGN="$LYNX_SIGN_COMMAND")
fi
makensis -V2 -DVERSION="$version" -DARCH="$arch" -DSTAGE="$(win "$stage")" \
    -DENVAR="$(win "$envar")" -DOUTFILE="$(win "$setup")" ${sign[@]+"${sign[@]}"} "$(win "$here/lynx.nsi")"
echo "$setup"
