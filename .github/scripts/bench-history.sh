#!/usr/bin/env bash
# Downloads the benchmark results of the newest four earlier CI runs on main into the
# directory $1, for `cargo xtask bench --history` (docs/TASKS.md T26.11). Runs from before
# tests/bench/baseline.json was last measured do not count. Needs GH_TOKEN and GH_REPO.
set -euo pipefail

out=$1
mkdir -p "$out"
since=$(sed -n 's/.*"since": "\(.*\)".*/\1/p' tests/bench/baseline.json)
found=0
# More than four: a run that failed before its benchmarks has no results.
for run in $(gh run list --workflow ci.yml --branch main --event push --status completed \
  --created ">=$since" --limit 12 --json databaseId --jq '.[].databaseId'); do
  if gh run download "$run" --pattern 'bench-*' --dir "$out/$run"; then
    found=$((found + 1))
  fi
  [ "$found" -lt 4 ] || break
done
echo "$found earlier runs since $since"
