#!/usr/bin/env bash
# Installs LLVM with llvm-config for the LLVM backend (docs/CODE.md §3.5, TASKS T18.1) and
# writes LLVM_SYS_231_PREFIX to $GITHUB_ENV.
#
# macOS uses Homebrew. Windows and Linux build LLVM from source once, as CODE.md describes:
# only the X86 and AArch64 targets, and no zlib, zstd, or libxml2, so linking lynxc needs
# no libraries beyond the system's (the official packages name compression libraries they
# do not ship). LLVM_DIR (default ~/.lynx-llvm) keeps the result; CI caches it.
set -euo pipefail
version=23.1.7
dir="${LLVM_DIR:-$HOME/.lynx-llvm}/$version"

build_from_source() {
    # On the workspace's disk ($RUNNER_TEMP), not /tmp, which can be small; removed even
    # when the build fails. The compiler's own temporary files go there too.
    local base="${RUNNER_TEMP:-${TMPDIR:-/tmp}}"
    [ "$windows" = 1 ] && base="$(cygpath -u "$base")"
    work="$(mktemp -d "$base/llvm-src.XXXXXX")"
    trap 'rm -rf "$work"' EXIT
    export TMPDIR="$work" TMP="$work" TEMP="$work"
    echo "Building LLVM $version from source into $dir (once per runner)"
    # Only llvm/, cmake/, and third-party/; mlgo-utils has symlinks Windows' tar cannot make.
    local src="llvm-project-$version.src"
    curl -fsSL "https://github.com/llvm/llvm-project/releases/download/llvmorg-$version/$src.tar.xz" |
        xz -d -c | tar -x -C "$work" --strip-components=1 --exclude="$src/llvm/utils/mlgo-utils" \
            "$src/llvm" "$src/cmake" "$src/third-party"
    command -v ninja >/dev/null && command -v cmake >/dev/null || python3 -m pip install --user cmake ninja
    export PATH="$HOME/.local/bin:$PATH"
    local extra=()
    if [ "$windows" = 1 ]; then
        # cl.exe, the DLL C runtime like Rust's, and no DIA SDK (CODE.md §3.5).
        extra=(-DCMAKE_C_COMPILER=cl -DCMAKE_CXX_COMPILER=cl
            -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL -DLLVM_ENABLE_DIA_SDK=OFF)
    fi
    cmake -S "$work/llvm" -B "$work/build" -G Ninja "${extra[@]}" \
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
    brew list llvm@23 >/dev/null 2>&1 || brew install llvm@23 2>/dev/null || brew install llvm
    prefix="$(brew --prefix llvm@23 2>/dev/null || brew --prefix llvm)"
    ;;
MINGW* | MSYS* | CYGWIN*)
    windows=1
    [ -x "$dir/bin/llvm-config.exe" ] || build_from_source
    prefix="$(cygpath -w "$dir")"
    ;;
*)
    [ -x "$dir/bin/llvm-config" ] || build_from_source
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
