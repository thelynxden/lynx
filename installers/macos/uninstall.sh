#!/bin/sh
# Removes Lynx installed by its macOS package: sudo /usr/local/lynx/uninstall.sh
set -eu
if [ "$(id -u)" != 0 ]; then
    echo "Run it with sudo: sudo $0" >&2
    exit 1
fi
rm -f /etc/paths.d/lynx
rm -rf /usr/local/lynx
pkgutil --forget dev.lynx.toolchain >/dev/null 2>&1 || true
echo "Lynx was removed."
