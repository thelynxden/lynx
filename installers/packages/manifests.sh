#!/usr/bin/env bash
# Writes the package-manager listings of a release (docs/TASKS.md T21.9): a Homebrew
# formula, a Scoop manifest, and winget manifests, for the files in <dist dir> as they
# will be downloaded from <base url>:
#
#   manifests.sh <version> <dist dir> <base url> <output dir>
#
# A manifest whose files are not all in <dist dir> is skipped, with a note.
set -euo pipefail
version="$1"
dist="$(cd "$2" && pwd)"
base="${3%/}"
mkdir -p "$4"
out="$(cd "$4" && pwd)"

hash() { sha256sum "$dist/$1" | cut -d' ' -f1; }
# have <manifest> <file>...: whether every file is there; says which is missing.
have() {
    local manifest="$1" file
    shift
    for file in "$@"; do
        [ -f "$dist/$file" ] || { echo "manifests.sh: no $manifest manifest: $file is missing" >&2; return 1; }
    done
}
mac_arm="lynx-$version-aarch64-apple-darwin.tar.gz"
mac_intel="lynx-$version-x86_64-apple-darwin.tar.gz"
linux_arm="lynx-$version-aarch64-unknown-linux-gnu.tar.gz"
linux_intel="lynx-$version-x86_64-unknown-linux-gnu.tar.gz"
win_x64="lynx-$version-x86_64-pc-windows-msvc"
win_arm="lynx-$version-aarch64-pc-windows-msvc"
setup_x64="lynx-$version-windows-x64-setup.exe"
setup_arm="lynx-$version-windows-arm64-setup.exe"
description="The Lynx programming language: the lynxc compiler and the Den build tool"

if have Homebrew "$mac_arm" "$mac_intel" "$linux_arm" "$linux_intel"; then
mkdir -p "$out/homebrew"
cat >"$out/homebrew/lynx.rb" <<RUBY
# Homebrew formula for the Lynx toolchain, written by installers/packages/manifests.sh.
class Lynx < Formula
  desc "$description"
  homepage "https://github.com/thelynxden/lynx"
  version "$version"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    on_arm do
      url "$base/$mac_arm"
      sha256 "$(hash "$mac_arm")"
    end
    on_intel do
      url "$base/$mac_intel"
      sha256 "$(hash "$mac_intel")"
    end
  end

  on_linux do
    on_arm do
      url "$base/$linux_arm"
      sha256 "$(hash "$linux_arm")"
    end
    on_intel do
      url "$base/$linux_intel"
      sha256 "$(hash "$linux_intel")"
    end
  end

  def install
    libexec.install "bin", "lib", "share"
    bin.install_symlink libexec/"bin/lynxc", libexec/"bin/den", libexec/"bin/lynx-lsp", libexec/"bin/lynxup"
  end

  def caveats
    "Lynx builds programs with the system's C compiler: on macOS, the Xcode Command Line Tools."
  end

  test do
    assert_equal "lynxc #{version}", shell_output("#{bin}/lynxc --version").strip
    system bin/"den", "new", "hello"
    cd "hello" do
      assert_match "Hello from hello!", shell_output("#{bin}/den run")
    end
  end
end
RUBY
fi

if have Scoop "$win_x64.zip" "$win_arm.zip"; then
mkdir -p "$out/scoop"
cat >"$out/scoop/lynx.json" <<JSON
{
    "version": "$version",
    "description": "$description",
    "homepage": "https://github.com/thelynxden/lynx",
    "license": "MIT|Apache-2.0",
    "notes": "Lynx builds programs with a C compiler: Build Tools for Visual Studio (C++), or Clang or GCC.",
    "architecture": {
        "64bit": {
            "url": "$base/$win_x64.zip",
            "hash": "$(hash "$win_x64.zip")",
            "extract_dir": "$win_x64"
        },
        "arm64": {
            "url": "$base/$win_arm.zip",
            "hash": "$(hash "$win_arm.zip")",
            "extract_dir": "$win_arm"
        }
    },
    "bin": ["bin\\\\lynxc.exe", "bin\\\\den.exe", "bin\\\\lynx-lsp.exe", "bin\\\\lynxup.exe"]
}
JSON
fi

if have winget "$setup_x64" "$setup_arm"; then
id="TheLynxDen.Lynx"
winget="$out/winget"
mkdir -p "$winget"
upper() { hash "$1" | tr 'a-f' 'A-F'; }
cat >"$winget/$id.yaml" <<YAML
PackageIdentifier: $id
PackageVersion: $version
DefaultLocale: en-US
ManifestType: version
ManifestVersion: 1.6.0
YAML
{
    cat <<YAML
PackageIdentifier: $id
PackageVersion: $version
InstallerType: nullsoft
Commands:
  - lynxc
  - den
Installers:
YAML
    for arch in x64 arm64; do
        setup="lynx-$version-windows-$arch-setup.exe"
        for scope in user machine; do
            switch=/CurrentUser
            [ "$scope" = machine ] && switch=/AllUsers
            cat <<YAML
  - Architecture: $arch
    Scope: $scope
    InstallerUrl: $base/$setup
    InstallerSha256: $(upper "$setup")
    InstallerSwitches:
      Silent: /S
      SilentWithProgress: /S
      Custom: $switch
YAML
        done
    done
    cat <<YAML
ManifestType: installer
ManifestVersion: 1.6.0
YAML
} >"$winget/$id.installer.yaml"
cat >"$winget/$id.locale.en-US.yaml" <<YAML
PackageIdentifier: $id
PackageVersion: $version
PackageLocale: en-US
Publisher: The Lynx project
PublisherUrl: https://github.com/thelynxden
PackageName: Lynx
PackageUrl: https://github.com/thelynxden/lynx
License: MIT OR Apache-2.0
ShortDescription: "$description"
Tags:
  - compiler
  - programming-language
ManifestType: defaultLocale
ManifestVersion: 1.6.0
YAML
fi
find "$out" -type f
