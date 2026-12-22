#!/usr/bin/env bash
# Installs LLVM with llvm-config for the LLVM backend (docs/CODE.md §3.5, TASKS T18.1) and
# writes LLVM_SYS_231_PREFIX to $GITHUB_ENV.
#
# LLVM is built from source as CODE.md describes: only the X86 and AArch64 targets, and no
# zlib, zstd, or libxml2, so linking lynxc needs no libraries beyond the system's (the
# official packages name compression libraries they do not ship). .github/workflows/llvm.yml
# builds it once per platform and uploads it to the llvm-<version> prerelease; this script
# downloads that build, and builds LLVM itself only when there is none (or when
# LLVM_FROM_SOURCE=1, as llvm.yml sets). Without a download, macOS uses Homebrew's bottle
# where there is one. LLVM_DIR (default ~/.lynx-llvm) keeps the result; CI caches it.
set -euo pipefail
version=23.1.7
dir="${LLVM_DIR:-$HOME/.lynx-llvm}/$version"

# CMake and Ninja for the build: the system's, or the official binaries in LLVM_DIR (the
# self-hosted runner has neither, nor root to install them).
build_tools() {
    local tools="${LLVM_DIR:-$HOME/.lynx-llvm}/tools"
    export PATH="$tools/cmake/bin:$tools:$PATH"
    command -v cmake >/dev/null && command -v ninja >/dev/null && return
    if [ "$(uname -s)" = Darwin ]; then
        brew install cmake ninja
        return
    fi
    [ "$(uname -s)" = Linux ] || { echo "install CMake and Ninja" >&2; exit 1; }
    local arch cmake_arch ninja_zip
    arch="$(uname -m)"
    case "$arch" in
    x86_64) cmake_arch=x86_64 ninja_zip=ninja-linux.zip ;;
    aarch64 | arm64) cmake_arch=aarch64 ninja_zip=ninja-linux-aarch64.zip ;;
    *) echo "unsupported machine $arch" >&2; exit 1 ;;
    esac
    mkdir -p "$tools/cmake"
    if ! command -v cmake >/dev/null; then
        curl -fsSL "https://github.com/Kitware/CMake/releases/download/v4.5.1/cmake-4.5.1-linux-$cmake_arch.tar.gz" |
            tar -xz -C "$tools/cmake" --strip-components=1
    fi
    if ! command -v ninja >/dev/null; then
        curl -fsSL -o "$tools/ninja.zip" "https://github.com/ninja-build/ninja/releases/download/v1.13.2/$ninja_zip"
        python3 -m zipfile -e "$tools/ninja.zip" "$tools"
        chmod +x "$tools/ninja"
        rm "$tools/ninja.zip"
    fi
    cmake --version | head -1
    ninja --version
}

# The name of this system's prebuilt LLVM, as llvm.yml uploads it.
asset_name() {
    local os arch
    case "$(uname -s)" in
    Darwin) os=macos ;;
    MINGW* | MSYS* | CYGWIN*) os=windows ;;
    *) os=linux ;;
    esac
    arch="$(uname -m)"
    # On Windows, the compiler's target: Git Bash itself may be x64 on an ARM64 machine.
    [ "$os" = windows ] && arch="${VSCMD_ARG_TGT_ARCH:-x64}"
    case "$arch" in
    x86_64 | amd64 | x64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    esac
    echo "llvm-$version-$os-$arch.tar.xz"
}
asset="$(asset_name)"

# Unpacks the prebuilt LLVM into $dir; fails when there is none.
download_prebuilt() {
    [ "${LLVM_FROM_SOURCE:-0}" != 1 ] || return 1
    local parent="${LLVM_DIR:-$HOME/.lynx-llvm}"
    local url="${LLVM_PREBUILT_URL:-https://github.com/thelynxden/lynx/releases/download/llvm-$version}/$asset"
    mkdir -p "$parent"
    echo "Downloading $url"
    if ! curl -fsSL --retry 3 -o "$parent/$asset" "$url"; then
        echo "No prebuilt LLVM there"
        rm -f "$parent/$asset"
        return 1
    fi
    rm -rf "$dir"
    xz -d -c "$parent/$asset" | tar -x -C "$parent"
    rm -f "$parent/$asset"
}

build_from_source() {
    # On the workspace's disk ($RUNNER_TEMP), not /tmp, which can be small; removed even
    # when the build fails. The compiler's own temporary files go there too.
    local base="${RUNNER_TEMP:-${TMPDIR:-/tmp}}"
    [ "$windows" = 1 ] && base="$(cygpath -u "$base")"
    work="$(mktemp -d "$base/llvm-src.XXXXXX")"
    # Keeping the exit status: macOS's bash 3.2 would otherwise exit with the trap's.
    trap 'status=$?; rm -rf "$work"; exit $status' EXIT
    export TMPDIR="$work" TMP="$work" TEMP="$work"
    echo "Building LLVM $version from source into $dir (once per runner)"
    # Only what the LLVM build reads (it needs libc/ for shared headers). Three files in
    # mlgo-utils are symlinks, which Windows' tar cannot make: they are copied instead.
    local src="llvm-project-$version.src"
    local links=(combine_training_corpus.py extract_ir.py make_corpus.py)
    local excludes=()
    for link in "${links[@]}"; do
        excludes+=(--exclude="$src/llvm/utils/mlgo-utils/$link")
    done
    curl -fsSL "https://github.com/llvm/llvm-project/releases/download/llvmorg-$version/$src.tar.xz" |
        xz -d -c | tar -x -C "$work" --strip-components=1 "${excludes[@]}" \
            "$src/llvm" "$src/cmake" "$src/third-party" "$src/libc"
    for link in "${links[@]}"; do
        cp "$work/llvm/utils/mlgo-utils/mlgo/corpus/$link" "$work/llvm/utils/mlgo-utils/$link"
    done
    build_tools
    local extra=()
    if [ "$windows" = 1 ]; then
        # cl.exe, the DLL C runtime like Rust's, and no DIA SDK (CODE.md §3.5).
        extra=(-DCMAKE_C_COMPILER=cl -DCMAKE_CXX_COMPILER=cl
            -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL -DLLVM_ENABLE_DIA_SDK=OFF)
    fi
    cmake -S "$work/llvm" -B "$work/build" -G Ninja ${extra[@]+"${extra[@]}"} \
        -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$dir" \
        -DLLVM_TARGETS_TO_BUILD="X86;AArch64" -DLLVM_ENABLE_PROJECTS="" \
        -DLLVM_INCLUDE_TESTS=OFF -DLLVM_INCLUDE_BENCHMARKS=OFF -DLLVM_INCLUDE_EXAMPLES=OFF \
        -DLLVM_INCLUDE_DOCS=OFF -DLLVM_ENABLE_BINDINGS=OFF \
        -DLLVM_ENABLE_ZLIB=OFF -DLLVM_ENABLE_ZSTD=OFF -DLLVM_ENABLE_LIBXML2=OFF
    # The libraries, headers, and llvm-config only; everything if those targets are missing.
    cmake --build "$work/build" --target install-llvm-libraries install-llvm-headers install-llvm-config ||
        cmake --build "$work/build" --target install
}

windows=0
case "$(uname -s)" in
Darwin)
    # Homebrew's llvm is the newest release; llvm@23 once a newer major version ships.
    # Runner images can have an older llvm, and a Homebrew that does not update itself, so
    # every candidate's version is checked. Homebrew is used only where it has a prebuilt
    # bottle: without one (Intel Macs), it would compile LLVM itself, for hours and without
    # output. Otherwise LLVM is built from source like on Linux, once, and cached.
    version_of() { "$1/bin/llvm-config" --version 2>/dev/null || true; }
    bottled() { brew ruby -e "exit(Formula['$1'].bottled? ? 0 : 1)" >/dev/null 2>&1; }
    prefix=""
    case "$(version_of "$dir")" in
    23.1.*) prefix="$dir" ;;
    *) download_prebuilt && prefix="$dir" ;;
    esac
    for formula in llvm@23 llvm; do
        [ -z "$prefix" ] && [ "${LLVM_FROM_SOURCE:-0}" != 1 ] || break
        if ! brew list "$formula" >/dev/null 2>&1; then
            bottled "$formula" || { echo "Homebrew $formula: no bottle here"; continue; }
            brew install "$formula" || true
        fi
        candidate="$(brew --prefix "$formula" 2>/dev/null || true)"
        found="$(version_of "$candidate")"
        echo "Homebrew $formula: ${found:-none} in ${candidate:-nowhere}"
        case "$found" in
        23.1.*) prefix="$candidate" ;;
        esac
    done
    if [ -z "$prefix" ] && [ "${LLVM_FROM_SOURCE:-0}" != 1 ] && brew update >/dev/null 2>&1 && bottled llvm; then
        brew upgrade llvm || true
        case "$(version_of "$(brew --prefix llvm 2>/dev/null)")" in
        23.1.*) prefix="$(brew --prefix llvm)" ;;
        esac
    fi
    if [ -z "$prefix" ]; then
        echo "Homebrew has no LLVM 23.1 bottle here; building it"
        build_from_source
        prefix="$dir"
    fi
    ;;
MINGW* | MSYS* | CYGWIN*)
    windows=1
    [ -x "$dir/bin/llvm-config.exe" ] || download_prebuilt || build_from_source
    prefix="$(cygpath -w "$dir")"
    ;;
*)
    [ -x "$dir/bin/llvm-config" ] || download_prebuilt || build_from_source
    prefix="$dir"
    ;;
esac

found="$("$prefix/bin/llvm-config" --version)"
case "$found" in
23.1.*) ;;
*) echo "expected LLVM 23.1, found $found in $prefix" >&2; exit 1 ;;
esac
echo "LLVM $found in $prefix; system libraries: $("$prefix/bin/llvm-config" --system-libs)"
echo "LLVM_SYS_231_PREFIX=$prefix" >> "$GITHUB_ENV"
echo "asset=$asset" >> "${GITHUB_OUTPUT:-/dev/null}"
echo "version=$version" >> "${GITHUB_OUTPUT:-/dev/null}"
# Whether the LLVM directory (which CI caches) holds this LLVM.
if [ "$prefix" = "$dir" ] || [ "$prefix" = "$(cygpath -w "$dir" 2>/dev/null)" ]; then
    echo "cache=true" >> "${GITHUB_OUTPUT:-/dev/null}"
fi

# The self-hosted runner sets LLVM_SYS_231_FFI_WORKAROUND where cargo sees it (not in
# this shell), so llvm-sys links libffi, which is installed there without the development
# link. On Linux, give the linker one in LLVM_DIR whenever libffi is installed.
if [ "$(uname -s)" = Linux ]; then
    # Some of these directories may not exist; find then fails, which is fine.
    library="$( (find /usr/lib /usr/lib64 /lib /lib64 -name 'libffi.so.*' 2>/dev/null || true) | sort | tail -1)"
    if [ -n "$library" ]; then
        link_dir="${LLVM_DIR:-$HOME/.lynx-llvm}/ffi"
        mkdir -p "$link_dir"
        ln -sf "$library" "$link_dir/libffi.so"
        echo "libffi for the linker: $library"
        echo "RUSTFLAGS=-L native=$link_dir ${RUSTFLAGS:-}" >> "$GITHUB_ENV"
    fi
fi
