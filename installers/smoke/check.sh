#!/bin/sh
# What every installer smoke test checks once Lynx is installed (docs/TASKS.md T21.8):
# check.sh <version>, in a shell whose PATH an installation set up.
set -eu
version="$1"
echo "lynxc: $(command -v lynxc), den: $(command -v den)"
test "$(lynxc --version)" = "lynxc $version"
test "$(den --version)" = "den version $version"
test "$(lynx-lsp --version)" = "lynx-lsp $version"
dir="$(mktemp -d)"
cd "$dir"
den new hello
cd hello
output="$(den run)"
echo "$output"
echo "$output" | grep -q "Hello from hello!"
cd /
rm -rf "$dir"
echo "The installed toolchain works."
