# Lynx — Code and Tooling

**Status:** Draft 0.3  
**Work plan:** [TASKS.md](TASKS.md)

This document lists what Lynx is written in, the tools each part needs, and how to set up a development machine. Development happens natively on Windows, macOS, or Linux; WSL is not required.

## 1. Components and their languages

| Component | Written in | Why |
|---|---|---|
| `lynxc`, the compiler | Rust | Enums and exhaustive `match` model syntax trees and IR directly. Fast native binary. `inkwell` gives a direct path to LLVM. |
| `compiler/`, the compiler in Lynx | Lynx | Self-hosting (Phase 24): the whole compiler with the C backend, checked against the Rust one stage by stage and by the language suite. |
| Runtime (startup, GC glue, exceptions) | C | Linked into every Lynx program, so it must compile with every platform's C compiler and match the C backend's output. |
| Garbage collectors | C: the runtime's own (`runtime/src/lynx_gc.c`) for LLVM builds, Boehm GC (vendored) for C backend builds | The runtime's own is precise and generational, using the layouts and write barriers the LLVM backend emits (Architecture §6). Boehm is a proven conservative collector that needs nothing from generated C. |
| Standard library | Lynx | The language's own libraries, built on a few runtime functions. |
| Den, the package manager | Go | Mostly networking, archives, hashing, and running processes, which Go's standard library covers. One static binary per platform, easy cross-compilation, fast builds. |
| Release tooling (`xtask`) | Rust | Builds everything and stages the release directory; one command on every OS. |
| Installers | NSIS (Windows), `pkgbuild`/`productbuild` (macOS), nFPM (Linux) | Each platform's native installer format. |

### 1.1 Why Rust for the compiler

| Language | For the compiler | Verdict |
|---|---|---|
| **Rust** | Sum types and pattern matching, native speed, Cargo workspaces, `inkwell` for LLVM, good diagnostic crates. Cost: graph-shaped data needs arenas with integer IDs. | **Chosen** |
| C# | Familiar shape, good pattern matching, but a GC'd compiler and thin LLVM bindings. | Alternative |
| OCaml | Excellent for compilers, small ecosystem. | Niche |
| C++ | Native LLVM API, but unsafe and slow to iterate. | No |
| Go | No sum types, weak LLVM bindings. | No for the compiler, yes for Den |

### 1.2 Why Go for Den

Den downloads packages, verifies checksums, extracts archives, reads YAML, writes lock files, and runs `lynxc`. Go's standard library already provides HTTP, TLS, `archive/tar`, `archive/zip`, `compress/gzip`, `crypto/sha256`, `os/exec`, and JSON. Den has no performance-critical inner loops, so Go's simplicity wins over Rust there. Den never links against the compiler; the two communicate through a JSON build plan and JSON diagnostics (Architecture §2.2), so they can be written in different languages.

## 2. This machine today

Checked on 2026-12-12 (Windows 11, x64):

| Tool | Status | Needed for |
|---|---|---|
| Rust 1.97.1, `stable-x86_64-pc-windows-msvc` | Installed | Compiler |
| Git | Installed | Source control |
| NSIS 3.13 (scoop) | Installed | Windows installer |
| winget, scoop | Installed | Installing the rest |
| **Build Tools for Visual Studio (C++ workload)** | **Missing** | **Linking anything Rust builds.** A test `cargo build` fails with "please ensure that Visual Studio 2017 or later, or Build Tools for Visual Studio were installed with the Visual C++ option". Also provides the Windows SDK that generated Lynx programs link against. |
| Go | Missing | Den |
| LLVM / Clang | Missing | Compiling the C backend's output (Clang), and later the LLVM backend |
| CMake, Ninja | Missing | Building Boehm GC, and later LLVM |

Scoop's `gcc` 13.2 (MinGW) is also installed. The MSVC Rust toolchain does not use it, and Lynx targets the MSVC ABI on Windows, so leave it as is.

## 3. Setup

### 3.1 Windows

```powershell
# 1. C++ build tools and Windows SDK (required before any Rust build links)
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"

# 2. Go, Clang, CMake, Ninja
scoop install go llvm cmake ninja

# 3. Rust components and test tools
rustup component add rustfmt clippy rust-analyzer
cargo install cargo-nextest cargo-insta

# 4. Linux package builder (optional locally; CI builds Linux packages)
go install github.com/goreleaser/nfpm/v2/cmd/nfpm@latest
```

Any Build Tools for Visual Studio version from 2022 on works; the requirement is the "Desktop development with C++" workload (`VCTools`), which brings the MSVC linker and the Windows SDK.

The NSIS installer script uses the EnVar plugin to edit `Path`. Plain NSIS string functions are limited to 1024 characters and can truncate a long `Path`, which breaks the user's system. Install the plugin into NSIS's `Plugins` folder before building the installer.

### 3.2 macOS

```sh
xcode-select --install                    # Clang, linker, SDK, pkgbuild, productbuild
brew install go llvm cmake ninja
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
rustup component add rustfmt clippy rust-analyzer
cargo install cargo-nextest cargo-insta
```

### 3.3 Linux (Debian/Ubuntu)

```sh
sudo apt install -y build-essential clang lld cmake ninja-build pkg-config git curl golang
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
rustup component add rustfmt clippy rust-analyzer
cargo install cargo-nextest cargo-insta
go install github.com/goreleaser/nfpm/v2/cmd/nfpm@latest
```

Ubuntu's `golang` package can lag behind; use the official Go download if it is older than the version in `den/go.mod`.

### 3.4 Check the setup

```powershell
cargo new --vcs none hello-check; cd hello-check; cargo run    # prints "Hello, world!"
go version
clang --version
cmake --version
makensis -VERSION                                              # Windows only
```

### 3.5 LLVM for the LLVM backend (Phase 18 in TASKS.md)

`inkwell` builds on `llvm-sys`, which needs `llvm-config` to find LLVM's libraries. Official LLVM release packages, including the Windows installer and scoop's `llvm`, generally do not include `llvm-config`. Packages that do include it: apt.llvm.org on Debian/Ubuntu, Fedora's `llvm-devel`, Arch's `llvm`, and Homebrew's `llvm`.

On Windows, build LLVM once from source, outside the Lynx repository, from an "x64 Native Tools Command Prompt for VS" (or after running `vcvars64.bat`):

```bat
git clone --depth 1 --branch llvmorg-23.1.7 https://github.com/llvm/llvm-project.git
cmake -S llvm-project\llvm -B llvm-build -G Ninja ^
  -DCMAKE_C_COMPILER=cl ^
  -DCMAKE_CXX_COMPILER=cl ^
  -DCMAKE_BUILD_TYPE=Release ^
  -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL ^
  -DLLVM_TARGETS_TO_BUILD="X86;AArch64" ^
  -DLLVM_ENABLE_PROJECTS="" ^
  -DLLVM_INCLUDE_TESTS=OFF ^
  -DLLVM_INCLUDE_BENCHMARKS=OFF ^
  -DLLVM_INCLUDE_EXAMPLES=OFF ^
  -DLLVM_ENABLE_DIA_SDK=OFF ^
  -DCMAKE_INSTALL_PREFIX=C:\llvm-23
cmake --build llvm-build --target install
setx LLVM_SYS_231_PREFIX C:\llvm-23
```

**Use `cl.exe`, not Clang.** If CMake picks up another compiler on `PATH` (for example scoop's `clang++`), `llvm-config --system-libs` prints GNU-style flags (`-lpsapi`) and `llvm-sys` fails with "system library '-lpsapi' does not appear to be a MSVC library file". Clang's GNU driver also defaults to the static C runtime, while Rust links the DLL runtime (`/MD`). Setting the compiler and runtime explicitly prevents both problems. Check the result with `llvm-config --system-libs`: it must print names like `psapi.lib`.

`LLVM_ENABLE_DIA_SDK=OFF` is needed because Build Tools for Visual Studio installs the DIA SDK without ATL; with DIA enabled the build stops with "Cannot open include file: 'atlbase.h'". Lynx does not need DIA, which only serves LLVM's PDB-reading tools.

`lynxc` builds with the LLVM backend by default (the `llvm` feature). Without an LLVM installation, build it with the C backend only: `cargo build -p lynxc --no-default-features`.

**Official packages do not work for this on Windows:** the `clang+llvm-…-windows-msvc` archive has `llvm-config` and static libraries, but they use the static C runtime (`/MT`, Rust uses `/MD`), and `llvm-config --system-libs` names zlib, zstd, and libxml2 libraries the archive does not contain. CI therefore builds LLVM from source on Windows and Linux with `.github/scripts/install-llvm.sh` (the settings above, plus `-DLLVM_ENABLE_ZLIB=OFF -DLLVM_ENABLE_ZSTD=OFF -DLLVM_ENABLE_LIBXML2=OFF`) and caches the result. To skip that hour, `.github/workflows/llvm.yml` (run by hand) builds it once for every release platform, macOS included, and uploads it to the `llvm-23.1.7` prerelease; `install-llvm.sh` downloads it from there and builds LLVM itself only when the download is missing. Run that workflow again after changing the LLVM version or its build options; for a new version, create its `llvm-<version>` prerelease by hand first (`gh release create llvm-<version> --prerelease --latest=false`), because the workflow's token may upload to a release but not create one.

The workspace's `Cargo.toml`:

```toml
inkwell = { version = "0.11", default-features = false, features = ["llvm23-1", "target-x86", "target-aarch64"] }
```

- `default-features = false` is required: inkwell otherwise enables every LLVM target, and linking fails against an LLVM built with only X86 and AArch64.
- **Pinned version: LLVM 23.1.7** (checked 2026-12-12). It is the newest LLVM release, and the newest that `inkwell` 0.11.0 supports (features `llvm12-0` to `llvm23-1`, through `llvm-sys` 231). Any later 23.1.x patch release works with the same feature and variable.
- Move to LLVM 24 only after `inkwell` publishes an `llvm24-1` feature, and change the tag, the feature, the prefix, and the environment variable together. Only one LLVM feature may be enabled.
- The environment variable is named after the `llvm-sys` major version (`231` for LLVM 23.1). `llvm-sys` then looks for `llvm-config` only in `<prefix>\bin`.
- Use the same LLVM version on every platform and in CI (T18.1).
- The build takes an hour or more and several GB of disk.

### 3.6 The VS Code extension

`editors/vscode` needs Node.js 22 (`npm install` there). Opened in VS Code, the repository's `.vscode/launch.json` runs the extension in an Extension Development Host on a sample folder, with `lynxc`, `lynx-lsp`, and `den` freshly built into `target/debug` first on its `PATH`, and runs its tests; [editors/vscode/README.md](../editors/vscode/README.md) ("Developing the extension") explains each configuration.

## 4. Libraries

### 4.1 Rust (compiler, runtime build, xtask)

| Crate | Used for |
|---|---|
| `clap` | `lynxc` command line |
| `serde`, `serde_json` | Build plan input, JSON diagnostics output |
| `ariadne` (or `codespan-reporting`) | Human-readable diagnostics with source snippets |
| `cc` | Checks that the C runtime compiles without warnings (`build.rs`); finds MSVC on Windows at run time |
| `jsonschema` | Tests: build plans and JSON diagnostics match `schemas/` |
| `insta` | Snapshot tests for tokens, AST, types, and IR |
| `libtest-mimic` | Custom test harness that turns each `.lynx` test file into a test |
| `tempfile` | Temporary output directories in tests |
| `inkwell` | LLVM backend (Phase 18) |

Den reads `lynx.yaml`, so the compiler needs no YAML library.

### 4.2 Go (Den)

| Package | Used for |
|---|---|
| Standard library | HTTP, TLS, archives, hashing, JSON, processes |
| `go.yaml.in/yaml/v4` | `lynx.yaml`. This is the maintained continuation of `gopkg.in/yaml.v3`, whose v2 and v3 lines now get security fixes only. |
| `github.com/spf13/cobra` | Subcommands, flags, and help text |
| `golang.org/x/mod/semver` | Version comparison |
| `github.com/rogpeppe/go-internal/testscript` | End-to-end CLI tests written as scripts |

### 4.3 C (runtime)

| Library | Used for |
|---|---|
| Boehm GC (`bdwgc`) | Garbage collection in C backend builds. A git submodule at `runtime/bdwgc`, pinned to a release tag, so every platform uses the same version. `lynx_runtime_build` embeds its sources in `lynxc`, and the driver builds it from the single-file `extra/gc.c` with the program's own C compiler (no CMake needed), once per compiler, with `NO_MSGBOX_ON_ERROR` (fatal errors go to stderr), `NO_EXECUTE_PERMISSION` (macOS on Apple silicon refuses executable heap pages), and `GC_THREADS` (lynx:threading); see Architecture §5. With threads the collector needs atomic operations: Clang and GCC builds use their builtins (`GC_BUILTIN_ATOMIC`), and MSVC builds use `runtime/msvc/atomic_ops.h`, a small header on `_Interlocked` intrinsics, instead of the libatomic_ops library. |

## 5. Repository layout

```text
lynx/
├── Cargo.toml                   # Rust workspace
├── schemas/                     # JSON Schemas: build plan, diagnostics (Architecture §2.2), processor model
├── fuzz/                        # cargo fuzz targets for lexer and parser
├── crates/
│   ├── lynx_diagnostics/        # spans, source maps, diagnostics, error codes
│   ├── lynx_syntax/             # tokens, lexer, parser, AST
│   ├── lynx_sema/               # names, types, null checks, definite assignment, annotations
│   ├── lynx_ir/                 # Lynx IR and lowering
│   ├── lynx_codegen_c/          # stage 1 backend
│   ├── lynx_codegen_llvm/       # stage 2 backend (Phase 18)
│   ├── lynx_driver/             # build plans, pipeline orchestration, invoking the C compiler and linker
│   ├── lynxc/                   # compiler executable
│   ├── lynx_lsp/                # lynx-lsp, the language server
│   └── lynx_runtime_build/      # embeds runtime/ for the driver; checks it compiles cleanly
├── runtime/
│   ├── include/lynx.h           # header included by generated C
│   ├── src/                     # C runtime
│   └── bdwgc/                   # git submodule: the garbage collector
├── stdlib/                      # lynx:core, lynx:collections, ... as .lynx sources
├── den/                         # Go module: Den
│   ├── go.mod
│   ├── cmd/den/
│   └── internal/
├── xtask/                       # cargo xtask: dist, test-all, release staging
├── editors/vscode/              # VS Code extension: grammar, language server client, run and debug
├── installers/
│   ├── windows/                 # lynx.nsi and build.sh (NSIS)
│   ├── macos/                   # build.sh (pkgbuild, productbuild), distribution.xml, scripts
│   ├── linux/                   # nfpm.yaml and build.sh
│   ├── unix/install.sh          # installs a .tar.gz archive
│   ├── packages/manifests.sh    # Homebrew, Scoop, and winget listings
│   └── smoke/                   # installer smoke tests (T21.8)
├── tests/
│   ├── run/                     # programs with expected output
│   ├── errors/                  # programs that must fail, with expected diagnostics
│   └── examples/                # docs/examples compiled as tests
├── .github/workflows/           # CI and release pipelines
└── docs/
```

## 6. Conventions

- **Formatting:** `cargo fmt` and `gofmt`. CI fails on unformatted code.
- **Lints:** `cargo clippy --workspace -- -D warnings` and `go vet ./...`.
- **Line endings:** a `.gitattributes` with `* text=auto eol=lf`. Golden-output tests normalize `\r\n` to `\n` before comparing, so tests pass on Windows.
- **Errors:** compiler code never panics on bad user input. A panic is a compiler bug and is reported as an internal error (exit code `2`).
- **Diagnostics:** every user-facing error has a stable code (`E0001`) and a test in `tests/errors/`.
- **Commands:**

| Command | Runs |
|---|---|
| `cargo nextest run --workspace` | All Rust tests |
| `cargo insta review` | Review changed snapshots |
| `go test ./...` (in `den/`) | All Den tests |
| `cargo xtask test-all` | Rust tests, Den tests, then the example programs end to end |
| `cargo xtask bootstrap` | Builds the compiler written in Lynx with `lynxc`, then with itself twice, and checks that every stage produces the same IR and C (T24.3) |
| `cargo xtask stress` | Runs programs that work the garbage collector hard, over and over on every processor, to find errors that depend on timing; `--minutes N` sets how long. `stress.yml` runs it every night on Windows, macOS, and Linux |
| `cargo xtask dist` | Release build of `lynxc` and Den, staged into `dist/lynx-<version>-<target>/`, checked, and archived (run it in a Visual Studio developer shell on Windows, for the C++ runtime DLLs) |
| `cargo run -p lynxc -- run file.lynx` | Compile and run a program (`--release` for release mode; `--backend c`, `llvm`, or `interp`) |
| `cargo xtask bench` | Release builds of `tests/bench` with the C and LLVM backends: same output, LLVM at most 25% slower. `--compare` adds the C, Rust, Go, and Java versions; `--profile` splits Lynx's time into allocation, marking, sweeping, and the program's own code, and adds every version's peak memory; `--json PATH` writes the results; names select benchmarks |

### 6.1 Backends

`lynxc build` and `lynxc run` use the C backend for debug builds and the LLVM backend for release builds (`--backend` chooses). The LLVM backend writes LLVM IR as text and has LLVM parse, verify, optimize (`default<O2>` in release builds), and compile it; the C compiler links the object with the runtime, built with `LYNX_UNWIND` for zero-cost exceptions. Useful options of `lynxc build`:

- `--emit-llvm PATH` writes the LLVM IR, `--emit-c PATH` the C, `--dump-ir` prints Lynx IR.
- `--target TRIPLE` builds for another target (x64 or ARM64 on Windows, Linux, or macOS). Linking for another target needs Clang and the target's C libraries; `--emit-obj PATH` writes the object file without linking.
- `--build-script` builds a `lynx.build.lynx` into the program Den runs it as (Architecture §8.2); `--dep-file PATH` also lists the files it is made from.

**Debugging (T18.6):** debug builds with the LLVM backend carry line tables and variable descriptions: DWARF on Linux and macOS, CodeView with a `.pdb` file on Windows. To check by hand:

```sh
lynxc build --backend llvm program.lynx -o program
lldb program            # or gdb, or Visual Studio / WinDbg with the .pdb
(lldb) breakpoint set --file program.lynx --line 3
(lldb) run              # stops at line 3 with the Lynx source shown
(lldb) frame variable   # the function's parameters and local variables
(lldb) bt               # Lynx functions with their files and lines
```

### 6.2 Which C compiler `lynxc` uses

`lynxc build` and `lynxc run` compile the generated C with, in order: the compiler named by the `LYNX_CC` environment variable, `clang`, MSVC's `cl.exe` (Windows, found through the Visual Studio installation), then `gcc` or `cc`. The runtime (`runtime/`) is embedded in `lynxc` and compiled together with each program, so no library paths need to be configured.

### 6.3 Making a release

1. Set the version in the workspace `Cargo.toml`; `lynxc` and Den both take it from there.
2. Run the release workflow by hand (Actions, "Release", "Run workflow") for a dry run: it builds every target and installer and smoke-tests them on clean machines, and publishes nothing.
3. Push a tag `v<version>`: the same workflow publishes a GitHub Release with every archive, installer, and package, plus `SHA256SUMS`. Before it publishes, it waits for a maintainer to approve it in the `release` environment. A release is immutable: its files and its tag cannot change, and `v*` tags cannot be moved or deleted. If the workflow fails because of the code, fix it and release the next version number. Add what changed to `CHANGELOG.md`.

To build an installer locally: `cargo xtask dist`, then `installers/windows/build.sh`, `installers/macos/build.sh`, or `installers/linux/build.sh` with the staged directory. Signing, notarization, the Homebrew tap, the Scoop bucket, and winget submission need the secrets listed at the top of `release.yml`.

## 7. What to do now

1. Install Build Tools for Visual Studio, Go, LLVM, CMake, and Ninja (§3.1), then run the checks in §3.4.
2. `git init` in `D:\PersonalProjects\Lynx` and add `.gitattributes`, `.gitignore`, and the license.
3. Do Phase 0 of [TASKS.md](TASKS.md): workspace skeleton, CI on Windows, macOS, and Linux, and the test harness.
4. Do Phases 1 to 5 to reach the first milestone: `docs/examples/01-hello-world.lynx` compiles to a native executable through the C backend and prints `Hello, Lynx!`.

Everything after that milestone adds language features one tested slice at a time.
