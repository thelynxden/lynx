#!/bin/sh
# Installs the Lynx toolchain from this archive (docs/TASKS.md T21.5).
#
#   ./install.sh [--prefix DIR]     install to DIR/lib/lynx, with links in DIR/bin
#   ./install.sh --uninstall [--prefix DIR]
#
# The default prefix is /usr/local when run as root, else ~/.local. An installed copy of
# this script, DIR/lib/lynx/install.sh, uninstalls.
set -eu

if [ "$(id -u)" = 0 ]; then prefix=/usr/local; else prefix="$HOME/.local"; fi
uninstall=false
while [ $# -gt 0 ]; do
    case "$1" in
    --prefix) prefix="$2"; shift 2 ;;
    --prefix=*) prefix="${1#--prefix=}"; shift ;;
    --uninstall) uninstall=true; shift ;;
    -h | --help) sed -n '2,9p' "$0"; exit 0 ;;
    *) echo "install.sh: unknown option $1" >&2; exit 2 ;;
    esac
done
home="$prefix/lib/lynx"

if $uninstall; then
    for tool in lynxc den lynx-lsp lynxup; do
        # Only links to this installation.
        if [ -L "$prefix/bin/$tool" ] && [ "$(readlink "$prefix/bin/$tool")" = "$home/bin/$tool" ]; then
            rm -f "$prefix/bin/$tool"
        fi
    done
    rm -rf "$home"
    echo "Lynx was removed from $home"
    exit 0
fi

here="$(cd "$(dirname "$0")" && pwd)"
if [ ! -x "$here/bin/lynxc" ]; then
    echo "install.sh: run it from the unpacked Lynx archive" >&2
    exit 1
fi
rm -rf "$home"
mkdir -p "$home" "$prefix/bin"
cp -R "$here/bin" "$here/lib" "$here/share" "$home/"
cp "$here/install.sh" "$home/install.sh"
# A version without lynxup leaves no link to it.
if [ ! -e "$home/bin/lynxup" ] && [ -L "$prefix/bin/lynxup" ]; then rm -f "$prefix/bin/lynxup"; fi
for tool in lynxc den lynx-lsp lynxup; do
    ln -sf "$home/bin/$tool" "$prefix/bin/$tool"
done
echo "Lynx $("$home/bin/lynxc" --version | cut -d' ' -f2) is installed in $home, with lynxc, den, lynx-lsp, and lynxup in $prefix/bin"

case ":$PATH:" in
*":$prefix/bin:"*) ;;
*) echo "Add $prefix/bin to PATH to use them." ;;
esac
# Programs that Lynx builds need a C compiler and linker (Architecture §10).
if ! command -v cc >/dev/null 2>&1 && ! command -v gcc >/dev/null 2>&1 && ! command -v clang >/dev/null 2>&1; then
    echo "Lynx needs a C compiler to build programs, and none was found: install gcc or clang."
fi
