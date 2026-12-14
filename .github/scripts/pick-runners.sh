#!/usr/bin/env bash
# Picks runners for CI and releases: Namespace's (profiles namespace-profile-lynxrunner for
# Linux amd64 and namespace-profile-lynx-macos for macOS arm64) while Namespace's status
# page shows them working, and GitHub-hosted runners otherwise, including when the page
# cannot be reached. Pull requests from forks (FORK=true) always use GitHub's runners, so
# outside code does not run on paid machines.
#
# Writes linux=, macos=, and os= (a JSON list with windows-latest, for a matrix) to
# $GITHUB_OUTPUT.
set -euo pipefail
linux=ubuntu-latest
macos=macos-latest
if [ "${FORK:-false}" = true ]; then
    echo "A pull request from a fork: GitHub-hosted runners"
elif summary=$(curl -fsSL -m 20 https://namespace-status.com/api/v2/summary.json); then
    # Every named component must be operational.
    up() {
        local component status
        for component in "$@"; do
            status=$(jq -r --arg c "$component" '.components[] | select(.name == $c) | .status' <<<"$summary")
            [ "$status" = operational ] || { echo "Namespace: $component is ${status:-missing}"; return 1; }
        done
    }
    if up "GitHub Runners" "Linux amd64"; then
        linux=namespace-profile-lynxrunner
    else
        echo "::notice::Namespace has issues with Linux runners: using ubuntu-latest"
    fi
    if up "GitHub Runners" "MacOS arm64"; then
        macos=namespace-profile-lynx-macos
    else
        echo "::notice::Namespace has issues with macOS runners: using macos-latest"
    fi
else
    echo "::warning::Namespace's status page cannot be reached: using GitHub-hosted runners"
fi
echo "Linux: $linux; macOS: $macos; Windows: windows-latest"
{
    echo "linux=$linux"
    echo "macos=$macos"
    echo "os=[\"windows-latest\", \"$macos\", \"$linux\"]"
} >>"${GITHUB_OUTPUT:-/dev/stdout}"
