#!/bin/sh
# What every installer smoke test checks once Lynx is installed (docs/TASKS.md T21.8):
# check.sh <version>, in a shell whose PATH an installation set up.
set -eu
version="$1"
echo "lynxc: $(command -v lynxc), den: $(command -v den)"
test "$(lynxc --version)" = "lynxc $version"
test "$(den --version)" = "den version $version"
test "$(lynx-lsp --version)" = "lynx-lsp $version"
test "$(lynxup --version)" = "lynxup version $version"
dir="$(mktemp -d)"
cd "$dir"
den new hello
cd hello
output="$(den run)"
echo "$output"
echo "$output" | grep -q "Hello from hello!"
cd /
rm -rf "$dir"
# Installs this version again, from serve.sh.
if [ -n "${LYNXUP_RELEASES:-}" ]; then
    lynxup show
    lynxup update "$version" --force
    test "$(lynxc --version)" = "lynxc $version"
    test "$(lynxup --version)" = "lynxup version $version"
fi
echo "The installed toolchain works."
