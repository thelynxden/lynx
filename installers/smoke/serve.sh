#!/usr/bin/env bash
# Serves the files of a build as a release, for lynxup in the smoke tests:
#
#   serve.sh <version> <dist dir>      then LYNXUP_RELEASES=http://127.0.0.1:8766
set -euo pipefail
version="$1"
root="$(mktemp -d)"
files="$root/download/v$version"
mkdir -p "$files"
find "$2" -type f \( -name 'lynx-*' -o -name 'lynx_*' \) -exec cp {} "$files/" \;
(cd "$files" && sha256sum -- * >"$root/SHA256SUMS" && mv "$root/SHA256SUMS" .)
for python in python3 python; do "$python" -c 'import http.server' 2>/dev/null && break; done
(cd "$root" && nohup "$python" -m http.server 8766 --bind 127.0.0.1 >/dev/null 2>&1 &)
for _ in 1 2 3 4 5 6 7 8 9 10; do
    curl -fsS -o /dev/null "http://127.0.0.1:8766/download/v$version/SHA256SUMS" && exit 0
    sleep 1
done
echo "serve.sh: the server did not start" >&2
exit 1
