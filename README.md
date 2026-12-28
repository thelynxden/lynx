<p align="center"><a href="https://lynxlang.dev"><img src="assets/banner.png" alt="Lynx: the performant, memory-safe and flexible programming language" width="100%"></a></p>

# Lynx

[![CI](https://img.shields.io/github/actions/workflow/status/thelynxden/lynx/ci.yml?branch=main&label=CI&labelColor=06070b)](https://github.com/thelynxden/lynx/actions/workflows/ci.yml)
[![Website](https://img.shields.io/website?url=https%3A%2F%2Flynxlang.dev&label=lynxlang.dev&up_color=0a9bf5&labelColor=06070b)](https://lynxlang.dev)
[![Docs](https://img.shields.io/website?url=https%3A%2F%2Fdocs.lynxlang.dev&label=docs&up_color=0a9bf5&labelColor=06070b)](https://docs.lynxlang.dev)
[![Discord](https://img.shields.io/badge/Discord-join%20us-0a9bf5?logo=discord&logoColor=white&labelColor=06070b)](https://discord.lynxlang.dev)
[![License: MIT or Apache 2.0](https://img.shields.io/badge/license-MIT%20or%20Apache%202.0-0a9bf5?labelColor=06070b)](#license)

The performant, memory-safe and flexible programming language.

Lynx is a statically typed language that compiles to native code. It reads like Java, is shaped like C#, and imports like JavaScript: garbage-collected classes for productivity, value structs for performance, and null safety by default.

```java
import { List } from "lynx:collections";

struct Vector3
{
    double x;
    double y;
    double z = 0.0;
}

class Player
{
    private string name;
    private string? nickname;

    public Player(string name, string? nickname)
    {
        this.name = name;
        this.nickname = nickname;
    }

    public string displayName()
    {
        return nickname ?? name;
    }
}

void main()
{
    var players = new List<Player>();
    players.add(new Player("Steve", null));

    for (Player player : players)
    {
        println("Hello, " + player.displayName());
    }
}
```

## Status

**Early development.** Most of the language in the [specification](docs/Specification.md) works today, from classes and generics to async, with its standard library, Den, and editor support. [Download the newest release](https://lynxlang.dev/download) for Windows, macOS, or Linux, or [build it from source](#building-from-source). For VS Code, there is [an extension](https://marketplace.visualstudio.com/items?itemName=thelynxden.lynxlang). Details can still change.

The language design is written down, and the compiler is being built one tested phase at a time:

- [x] Phase 0: project setup, diagnostics, test harness
- [x] Phase 1: lexer (`lynxc lex <file>`)
- [x] Phase 2: parser (`lynxc parse --dump-ast <file>`, `lynxc check <file>`)
- [x] Phase 3: type checking (`lynxc check <file>`, `--dump-types`)
- [x] Phase 4: intermediate representation and its reference interpreter
- [x] Phase 5: C backend and runtime: `lynxc build` and `lynxc run` produce native executables
- [x] Phase 6: every primitive type, string methods, `toString()`, exact float formatting
- [x] Phase 7: structs, enums, and `switch`
- [x] Phase 8: classes, interfaces, inheritance, and the garbage collector
- [x] Phase 9: arrays, for-each, and `main(string[] args)`
- [x] Phase 10: null safety: `T?`, `?.`, `??`, `!!`, and narrowing
- [x] Phase 11: exceptions, `try`/`catch`/`finally`, try-with-resources, and stack traces
- [x] Phase 12: lambdas, closures, and anonymous classes
- [x] Phase 13: generics
- [x] Phase 14: modules and packages
- [x] Phase 15: annotations
- [x] Phase 16: standard library (`lynx:collections`, `strings`, `math`, `filesystem`, `json`, `testing`)
- [x] Phase 17: Den (`new`, `build`, `run`, `test`, `clean`, `add`, `remove`, `update`, `publish`; dependencies, `lynx.lock`, build cache)
- [x] Phase 18: LLVM backend (release builds, zero-cost exceptions, debug information, cross-compilation)
- [x] Phase 19: async/await, event loops, threads, TCP networking, and HTTP
- [x] Phase 20: programmatic builds with `lynx.build.lynx` and build tasks
- [x] Phase 21: installers and releases (Windows, macOS, and Linux installers; winget, Homebrew, and Scoop), except code signing
- [x] Phase 22: developer tools (`lynxc fmt`, `lynxc --explain`, LynxDoc and `lynxc doc`, the `lynx-lsp` language server, and a VS Code extension)
- [x] Phase 23: performance (a benchmark suite against C, Rust, Go, and Java; an IR optimizer; and a precise, generational garbage collector for LLVM builds)
- [x] Phase 24: self-hosting (the compiler written in Lynx, checked against the Rust one stage by stage, passes the language suite and builds itself identically in CI)
- [x] Phase 25: annotation processors (code generation at compile time, written in Lynx, in rounds, sandboxed and cached; `lynxc expand`)

The full plan, with every task and its tests, is in [docs/TASKS.md](docs/TASKS.md).

## Documentation

| Document | Contents |
|---|---|
| [Specification](docs/Specification.md) | The language: types, null safety, classes, structs, generics, modules, exceptions, async, annotations |
| [Grammar](docs/Grammar.md) | The full grammar and how its ambiguities are resolved |
| [Architecture](docs/Architecture.md) | Compiler pipeline, runtime, garbage collection, Den, storage, installers |
| [Annotation processors](docs/AnnotationProcessors.md) | Generating code at compile time |
| [Registry](docs/Registry.md) | The package registry protocol |
| [Code and tooling](docs/CODE.md) | What each part is written in, and how to set up a development machine |
| [Tasks](docs/TASKS.md) | The work plan and testing strategy |
| [Examples](docs/examples) | Example programs for each language feature |

## Repository

| Path | What it is |
|---|---|
| `crates/` | The compiler, `lynxc`, written in Rust |
| `den/` | Den, the package manager and build orchestrator, written in Go |
| `xtask/` | Repository automation (`cargo xtask test-all`) |
| `fuzz/` | Fuzz targets for the lexer and parser |
| `docs/` | Specification, design, and plans |

## Building from source

You need Rust (stable), Go, and a C compiler (Clang, GCC, or MSVC). [docs/CODE.md](docs/CODE.md) lists everything for Windows, macOS, and Linux.

```sh
git clone --recursive https://github.com/thelynxden/lynx   # or: git submodule update --init
cargo build
cargo xtask test-all                                         # all Rust and Go tests
cargo run -p lynxc -- run docs/examples/01-hello-world.lynx  # prints Hello, Lynx!
cargo run -p lynxc -- build docs/examples/03-functions.lynx  # writes a native executable
```

## Built with AI

Lynx is developed with AI assistance, and we say so openly.

The language design, documentation, and code are written together with Claude, an AI model made by Anthropic, working under the direction of the project's maintainer. The maintainer decides what Lynx should be (its syntax, its semantics, and its priorities), and Claude helps write the specification and the implementation. Commits that Claude contributed to carry a `Co-Authored-By: Claude` line, so you can see exactly which ones they are.

AI-written code is held to the same bar as any other code here:

- Every task in [docs/TASKS.md](docs/TASKS.md) lists the tests it needs, and nothing is marked done without them.
- Formatting, lints (with warnings as errors), and tests run on Windows, macOS, and Linux for every change.
- Compiler output that can be inspected (tokens, diagnostics, and later syntax trees and IR) is checked with reviewed snapshot tests.

If you find a problem, whoever or whatever wrote the code, please open an issue.

## License

Lynx is licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Lynx by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

## Code signing policy

<p align="center"><a href="https://lynxlang.dev/download#code-signing"><img src="assets/code-signing.png" alt="Code signing for Lynx and Den: in progress, through SignPath.io with a certificate by SignPath Foundation. Releases are not signed yet." width="100%"></a></p>

Lynx is preparing to apply for free code signing provided by [SignPath.io](https://about.signpath.io), with a certificate by [SignPath Foundation](https://signpath.org). It will cover the Windows programs and installers of the whole project, Lynx and Den. Releases are not signed yet.

- Committers and reviewers: [members of The Lynx Den](https://github.com/orgs/thelynxden/people)
- Approvers: [owners of The Lynx Den](https://github.com/orgs/thelynxden/people?query=role%3Aowner)
- Privacy: this program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.
