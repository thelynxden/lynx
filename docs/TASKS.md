# Lynx — Tasks

**Status:** Draft 0.3  
**Tooling:** [CODE.md](CODE.md) · **Language:** [Specification.md](Specification.md) · **Design:** [Architecture.md](Architecture.md)

The complete work plan for the compiler (Rust), runtime (C), standard library (Lynx), Den (Go), and installers. Phases are ordered so every phase ends with programs that compile, run, and are tested. Den (Phase 17) can be built in parallel once Phase 5 is done.

## How to use this file

- Each task has an ID (`T5.3`) used in commit messages and pull requests.
- Each task lists its tests. A task is done when:
  1. The code is merged with the tests listed.
  2. CI is green on Windows, macOS, and Linux.
  3. Any behavior that differs from the specification is reflected in the spec in the same change.
- Tick the box when the task is done.

## Testing strategy

| Kind | Where | Tool | What it checks |
|---|---|---|---|
| Unit tests | Next to the code (`#[cfg(test)]`, `_test.go`) | `cargo nextest`, `go test` | Single functions and data structures |
| Snapshot tests | `crates/*/tests/snapshots/` | `insta` | Token streams, ASTs, types, IR, and diagnostics as reviewed text |
| Run tests | `tests/run/*.lynx` + `.out` | Custom harness (`libtest-mimic`) | The program compiles, runs, and prints exactly the expected output |
| Error tests | `tests/errors/*.lynx` | Same harness | The program fails with the expected diagnostics |
| Example tests | `tests/examples/` | Same harness | Every file in `docs/examples` behaves as documented |
| Fuzz tests | `fuzz/` | `cargo fuzz` (Linux CI, nightly) | The lexer and parser never panic or hang |
| Differential tests | Run tests | Harness | The IR interpreter, C backend, and LLVM backend agree, in Debug and Release |
| Benchmarks | `tests/bench` | `cargo xtask bench` | The LLVM backend's release builds are as fast as the C backend's; `--compare` measures C, Rust, Go, and Java too |
| Debugger check | Manual | lldb, gdb, or Visual Studio | Breakpoints on Lynx lines work (CODE.md §6.1) |
| CLI tests | `den/internal/cli/testdata/script/*.txtar` | `testscript` | Den commands end to end |
| Installer tests | CI release job | Shell / PowerShell | Install, use, and uninstall on clean machines |

### Run test format

`tests/run/arithmetic.lynx`:

```java
void main()
{
    println(1 + 2);
}
```

`tests/run/arithmetic.out`:

```text
3
```

Optional header comments control the test: `// exit-code: 1`, `// mode: debug`, `// stderr-contains: OverflowException`. Output is compared after converting `\r\n` to `\n`.

### Error test format

Expected diagnostics are written on the line they refer to, with their error code:

```java
void main()
{
    string? name = null;
    println(name.length());    //~ ERROR E0402
}
```

The harness fails if an expected diagnostic is missing or an unexpected one appears.

## Examples by phase

| Example | Fully passing after |
|---|---|
| 01 hello world, 03 functions | Phase 5 |
| 15 control flow | Phase 9 |
| 06 structs, 18 enums and switch | Phase 7 |
| 04 classes, 17 inheritance | Phase 8 |
| 02 variables and types, 16 null safety | Phase 10 |
| 05 interfaces and lambdas, 14 build task interface | Phase 12 |
| 07 generics | Phase 13 |
| 08 imports, 09 exports | Phase 14 (with fixture modules) |
| 20 annotations | Phase 15 |
| 10 error handling, 19 arrays and collections | Phase 16 |
| 12 build YAML | Phase 17 |
| 11 async/await | Phase 19 |
| 13 build script | Phase 20 |

---

## Phase 0 — Project setup and infrastructure

- [x] **T0.1** `git init`; add `.gitattributes` (`* text=auto eol=lf`), `.gitignore` (`target/`, `dist/`, `.lynx/`), `LICENSE`, and a root `README.md`.
- [x] **T0.2** Create the Cargo workspace with the crates from CODE.md §5 as empty libraries, plus `lynxc` printing `lynxc --version`. *Test:* integration test runs `lynxc --version` and checks the output.
- [x] **T0.3** Create the `den/` Go module with a cobra root command and `den --version`. *Test:* `go test` checks the version output.
- [x] **T0.4** Create the `xtask` crate with `cargo xtask test-all` (runs Rust tests, then Go tests) and a `dist` stub. *Test:* `cargo xtask test-all` passes locally.
- [x] **T0.5** CI workflow for Windows, macOS, and Linux: `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo nextest run`, `gofmt -l`, `go vet`, `go test`. *Test:* a pull request with a formatting error fails CI.
- [x] **T0.6** `lynx_diagnostics` crate: file IDs, byte-offset spans, line/column lookup, a `Diagnostic` type (code, severity, message, labeled spans, notes), a human renderer (`ariadne`), and a JSON renderer. *Test:* snapshot tests of both renderings, including multi-line spans and CRLF sources.
- [x] **T0.7** Error-code registry: one table of codes with short descriptions, so codes are never reused. *Test:* unit test that codes are unique.
- [x] **T0.8** Test harness: discovers `tests/run`, `tests/errors`, and `tests/examples`; parses header comments and `//~` annotations; compares output with newline normalization. *Test:* harness self-tests using a fake compiler that returns canned results.

## Phase 1 — Lexer

- [x] **T1.1** Token kinds for every keyword (Spec §3.4), identifiers, and all operators and punctuation including `?.`, `??`, `??=`, `!!`, `->`, `@`. *Test:* snapshot of a file using every token.
- [x] **T1.2** Integer literals: decimal, `0x`, `0b`, `_` separators, `L`, `u`, `uL` suffixes; error when a value does not fit in 64 bits. *Test:* snapshots plus error tests for bad digits and overflow.
- [x] **T1.3** Floating-point literals with exponents and the `f` suffix. *Test:* snapshots and malformed-literal errors.
- [x] **T1.4** Character and string literals with all escapes, including `\u{...}`; errors for unknown escapes, unterminated literals, empty or multi-character `''`, and invalid code points (surrogates, above `10FFFF`). *Test:* one error test per case.
- [x] **T1.5** Comments: line, block (non-nesting), and doc comments kept for later attachment; error for an unterminated block comment. *Test:* snapshots.
- [x] **T1.6** Emit `>` as single tokens with a "joined to next" flag (Grammar §2). *Test:* `List<List<integer>>` and `a >> b` lex as expected.
- [x] **T1.7** Error recovery: an unknown character produces one diagnostic and lexing continues. *Test:* a file with three bad characters reports three errors.
- [x] **T1.8** Accept a UTF-8 BOM and CRLF line endings; reject invalid UTF-8 with a clear error. *Test:* fixtures with BOM, CRLF, and invalid bytes.
- [x] **T1.9** Fuzz target for the lexer. *Test:* runs 10 minutes in nightly CI without panics.
- [x] **T1.10** `lynxc lex --dump <file>` for debugging. *Test:* all `docs/examples` files lex with no errors.

## Phase 2 — Parser and AST

- [x] **T2.1** AST types for every construct in Grammar §3, stored in arenas with typed IDs and spans. *Test:* compiles; unit tests for arena helpers.
- [x] **T2.2** Parser infrastructure: token cursor, checkpoints for speculative parsing and rewinding, "expected X, found Y" errors, and recovery at `;` and `}`. *Test:* unit tests for checkpoint and rewind.
- [x] **T2.3** Imports and exports: named, aliased, namespace, default, side-effect, re-export. *Test:* snapshot per form; error tests for malformed imports.
- [x] **T2.4** Types: primitives, qualified names, type arguments, `?`, arrays, `Player?[]` versus `Player[]?`, and closing `>>`. *Test:* snapshots.
- [x] **T2.5** Functions, parameters, type parameters with `extends` and `&`, modifiers, and annotations with arguments (Grammar §4.6). *Test:* snapshots.
- [x] **T2.6** Class, interface, struct, enum, and annotation declarations; telling constructors, methods, and fields apart. *Test:* snapshots of examples 04, 06, 17, 18, 20.
- [x] **T2.7** Statements: blocks, local declarations using the declaration-or-expression rule (Grammar §4.1), `if`, `while`, `do`, `for`, for-each, `return`, `throw`, `break`, `continue`, `try` with multi-catch, `finally`, and resources. *Test:* snapshots, including `a < b > c;` parsing as a declaration.
- [x] **T2.8** Expressions by precedence climbing following Spec §8.1: prefix, postfix, `as`, `is` with binding, `? :`, assignment operators, right-associative `??`. *Test:* snapshot of a precedence table test that parenthesizes every expression.
- [x] **T2.9** Primary expressions: literals, `new` (objects, anonymous classes, arrays, `<>`), array literals, struct literals (Grammar §4.4), switch expressions with patterns, generic calls (§4.3), lambdas (§4.2). *Test:* snapshots plus ambiguity tests for each rule.
- [x] **T2.10** Source printer that turns an AST back into formatted Lynx. *Test:* property test: parse, print, parse again gives the same AST for every test file.
- [x] **T2.11** Error recovery quality: several independent syntax errors in one file are all reported, without cascades. *Test:* error tests with three errors each.
- [x] **T2.12** `lynxc parse --dump-ast <file>`; fuzz target for the parser. *Test:* every `docs/examples` file parses; fuzz runs in nightly CI.

## Phase 3 — Semantic analysis core

Covers a single module with top-level functions, primitives, and statements. Later phases extend it.

- [x] **T3.1** Scopes and name resolution for locals, parameters, and top-level functions; the no-shadowing rule (Spec §6.3); a stub prelude with `println`. *Test:* error tests for undefined names and illegal shadowing.
- [x] **T3.2** Type representation and interning: all primitives, `void` as unit, nullable wrapper, arrays, named and generic types (shapes only for now). *Test:* unit tests for equality and interning.
- [x] **T3.3** Expression typing: literals with target typing (Spec §3.5), arithmetic, comparison, logical, bitwise, assignment, compound assignment, `++`/`--`. *Test:* `--dump-types` snapshots; error tests for mismatches and `byte b = 300;`.
- [x] **T3.4** Implicit widening conversions (§4.2) and `as` numeric conversions. *Test:* table-driven tests of every allowed and rejected conversion.
- [x] **T3.5** Statement checking: `boolean` conditions, return types, "not all paths return", `break`/`continue` outside loops, unreachable-code warnings. *Test:* error tests for each.
- [x] **T3.6** Definite assignment and `final` rules (§6.1). *Test:* error tests: read before assignment, `final` assigned twice, assignment in one branch only.
- [x] **T3.7** `var` inference, including the errors for `var x = null;` and `var f = () -> 1;` (§6.2). *Test:* snapshots and error tests.
- [x] **T3.8** Function overloading and resolution (§10.3), including ambiguity errors. *Test:* tests of exact matches, widening matches, and ambiguous calls.
- [x] **T3.9** Constant evaluation for constant expressions; integer literal range checks. *Test:* unit tests of the evaluator.
- [x] **T3.10** Entry-point validation for all eight `main` signatures (§5.2). *Test:* error tests for a missing or invalid `main`.
- [x] **T3.11** `lynxc check <file>`: runs everything up to semantic analysis and prints diagnostics. *Test:* error tests run through this command.

## Phase 4 — Lynx IR and lowering

- [x] **T4.1** Define Lynx IR: typed, non-SSA, with explicit locals and basic blocks. Simple to emit as C and to give to LLVM, whose `mem2reg` pass builds SSA. *Test:* unit tests constructing IR by hand.
- [x] **T4.2** IR validator: type-consistent instructions, every block terminated, no use of undefined locals. *Test:* unit tests with deliberately broken IR.
- [x] **T4.3** Lower expressions and statements: short-circuit operators, `? :`, all loops, `break`/`continue`. *Test:* IR snapshots.
- [x] **T4.4** Insert overflow checks in Debug mode and division-by-zero checks in all modes (§4.1). *Test:* IR snapshots in both modes.
- [x] **T4.5** `lynxc build --dump-ir`. *Test:* snapshots for every run test.
- [x] **T4.6** IR interpreter, used as the reference for semantics. *Test:* all run tests produce the expected output under the interpreter.

## Phase 5 — C backend, runtime, and driver

**Milestone 1:** `01-hello-world.lynx` becomes a native executable on Windows, macOS, and Linux.

- [x] **T5.1** C emitter: map types to `<stdint.h>` types, functions, locals, blocks as labels and `goto`. Define the name-mangling scheme (module path, name, parameter types). *Test:* snapshots of generated C; the generated C compiles warning-free with Clang, GCC, and MSVC.
- [x] **T5.2** Runtime v0 in C: process entry, calling Lynx `main`, exit codes, `println` for primitives and strings, string representation (pointer and byte length, UTF-8), and a fatal-error path. *Test:* C unit tests built by CMake.
- [x] **T5.3** `lynx_runtime_build`: builds the runtime as a static library for the current target from `build.rs`. *Test:* builds in CI on all three platforms.
- [x] **T5.4** Driver: find a C compiler (Clang first; on Windows fall back to MSVC through the Visual Studio installation), compile the generated C, link with the runtime, and produce an executable. Clear errors when no C compiler or linker is found. *Test:* integration test builds and runs hello world.
- [x] **T5.5** Commands `lynxc build <file> -o <out>` and `lynxc run <file> [args]`. *Test:* run tests use `lynxc run`.
- [x] **T5.6** Build-plan input (`--plan <file>`) and JSON diagnostics (`--message-format json`), with JSON Schema files in `schemas/` (Architecture §2.2). *Test:* schema validation of produced JSON; a plan-based build test.
- [x] **T5.7** Debug and Release modes: optimization flags for the C compiler, overflow checks on or off. *Test:* the same program in both modes, including one that overflows.
- [x] **T5.8** Turn on the run-test harness in CI for all three platforms. *Test:* examples 01 and 03 pass everywhere.

## Phase 6 — Primitives, strings, and operators

- [x] **T6.1** All integer types including unsigned, `isize`, and `usize`; `float`, `double`, `character`. *Test:* run tests printing limits and arithmetic for each type.
- [x] **T6.2** Bitwise operators and shifts: arithmetic for signed, logical for unsigned, count masked to width (§8.2). *Test:* table-driven run tests.
- [x] **T6.3** `toString()` for every primitive. Floating-point uses shortest round-trip formatting implemented in the runtime, because C's `printf` formats differently on each platform and would break golden tests. *Test:* run tests with tricky values (`0.1`, `1e21`, NaN, infinities, `-0.0`).
- [x] **T6.4** Strings: concatenation with automatic `toString()`, content `==`, `length()`, and core methods (`trim`, `toUpperCase`, `toLowerCase`, `contains`, `startsWith`, `substring`). *Test:* run tests, including non-ASCII text.
- [x] **T6.5** `print` and `println` accepting any type, as a compiler intrinsic until generics exist (T13.8). *Test:* run tests for each type.
- [x] **T6.6** Overflow and division by zero stop the program with a clear message (they become exceptions in T11.8). *Test:* run tests with `exit-code` and `stderr-contains`.

## Phase 7 — Structs, enums, and switch

- [x] **T7.1** Struct declarations, literals with named fields, field defaults, and the "missing field" error. *Test:* run and error tests.
- [x] **T7.2** Value semantics: copies on assignment, argument passing, and return; `final` struct variables reject field assignment. *Test:* run test proving copies are independent.
- [x] **T7.3** Struct methods, constructors, and static members; `public`-by-default fields. *Test:* run tests.
- [x] **T7.4** Generated `==` and `toString()` for structs (§13.2). *Test:* run tests.
- [x] **T7.5** C-compatible layout (§13.3) and the error for structs that contain themselves. *Test:* a C test checks `sizeof` and field offsets match an equivalent C struct.
- [x] **T7.6** Enums: declarations, `name()`, `ordinal()`, `==`. *Test:* run tests. (`values()` returns an array, so it moved to T9.4.)
- [x] **T7.7** Switch statements and expressions: constants, enum constants, several labels per case, `default`, no fallthrough, exhaustiveness checking. *Test:* example 18; error tests for non-exhaustive switch expressions.

## Phase 8 — Classes, interfaces, and inheritance

- [x] **T8.1** Integrate Boehm GC (git submodule at `runtime/bdwgc`, embedded in `lynxc` and compiled once per C compiler into a cache; Architecture §5), initialize it at startup, and allocate every object with it. *Test:* stress run test allocating 10 million short-lived objects; memory stays bounded.
- [x] **T8.2** Classes: fields, field initializers, methods, `this`, implicit `this`, static members. *Test:* run tests.
- [x] **T8.3** Visibility checks for `public`, `protected`, `private`, and the default (§11.2). *Test:* error tests.
- [x] **T8.4** Constructors: overloads, `this(...)`, `super(...)`, implicit constructors, and definite assignment of non-null fields (§11.3). *Test:* run and error tests.
- [x] **T8.5** Object layout and runtime type information: header with type pointer, vtable, type name, and parent type. *Test:* IR and C snapshots.
- [x] **T8.6** Inheritance: `extends`, virtual dispatch, `final` classes and methods, `abstract` classes and methods, `super.method()`, and the implicit `Object` root with `toString` and `hashCode`. *Test:* run test covering example 17's classes; error tests for instantiating abstract classes and overriding `final` methods. (`equals(Object?)` moved to T10.7; example 17 itself needs arrays, T9.5.)
- [x] **T8.7** The `@Override` rule as a compiler-known annotation (generalized in Phase 15). *Test:* error tests for a missing and a misplaced `@Override`.
- [x] **T8.8** Interfaces: abstract methods, `default` and `static` methods, interfaces extending interfaces, and default-method conflicts. Choose and document the interface dispatch strategy (per-class interface tables found by interface ID; Architecture §4.1). *Test:* run and error tests.
- [x] **T8.9** Structs implementing interfaces, with boxing on conversion. *Test:* run test; IR snapshot shows the allocation.
- [x] **T8.10** `is` (with binding), `as` downcasts, and type patterns in `switch`. A failed cast stops the program (becomes `CastException` in T11.8). *Test:* run tests.
- [x] **T8.11** Example 04 passes. *Test:* example test.

## Phase 9 — Arrays

- [x] **T9.1** Array types, array literals with target typing, `new T[n]` with the default-value rule (§17.1). *Test:* run tests; error test for `new Player[10]`.
- [x] **T9.2** Indexing with bounds checks, `length()`, multi-dimensional arrays, array invariance. *Test:* run tests; out-of-bounds test with expected exit code.
- [x] **T9.3** For-each over arrays, with a fresh variable per iteration. *Test:* example 15 passes.
- [x] **T9.4** `values()` on enums (§14). *Test:* run test iterating every constant.
- [x] **T9.5** Example 17 passes (an array of shapes). *Test:* example test.

## Phase 10 — Null safety and nullable values

- [x] **T10.1** Nullable types, `null` assignability, and the error for member access on `T?` (§7.1, §7.2). *Test:* error tests.
- [x] **T10.2** `?.`, `??`, `??=`, and `!!`, with `!!` failing on null (becomes `NullException` in T11.8). *Test:* run tests.
- [x] **T10.3** Flow-sensitive narrowing after `== null`, `!= null`, and `is` checks, for locals and parameters only (§7.3). *Test:* run tests and error tests (narrowing a field must fail).
- [x] **T10.4** Nullable value types stored as value plus flag, without allocation (§7.5). *Test:* IR snapshot shows no allocation.
- [x] **T10.5** Nullable arrays and arrays of nullable elements. *Test:* run tests.
- [x] **T10.6** Examples 02 and 16 pass. *Test:* example tests.
- [x] **T10.7** `Object.equals(Object? other)` (identity by default, overridable), which needs a nullable parameter (§11.4). *Test:* run test.

## Phase 11 — Exceptions

- [x] **T11.1** Built-in `Exception` hierarchy in `lynx:core` (§20.2), with `message` and `cause`. *Test:* run tests constructing and inspecting exceptions.
- [x] **T11.2** `throw`, and `try`/`catch`/`finally` in the C backend using a runtime stack of `setjmp` handlers. Locals that are changed inside `try` and read in `catch` or `finally` must be `volatile` in the generated C, or values are lost. *Test:* run tests, including a value changed in `try` and printed in `catch`.
- [x] **T11.3** `finally` on normal exit, exception, `return`, `break`, and `continue`. *Test:* run test for each path.
- [x] **T11.4** Multi-catch, catch ordering, the unreachable-catch error, `final` catch variables, and the error for `return` inside `finally`. *Test:* run and error tests.
- [x] **T11.5** Try-with-resources with `Closeable`: reverse closing order, and the original exception wins when `close()` also throws. *Test:* run tests.
- [x] **T11.6** Uncaught exceptions print type, message, and stack trace to standard error and exit with code 1 (§5.2). *Test:* run test with `exit-code: 1` and `stderr-contains`.
- [x] **T11.7** Stack traces in Debug builds (a runtime stack of function names rather than DbgHelp or `backtrace`, so every compiler and the interpreter print the same trace; Architecture §4.1). *Test:* stderr contains function names.
- [x] **T11.8** Convert earlier fatal errors into exceptions: `OverflowException`, `ArithmeticException`, `IndexOutOfBoundsException`, `NullException`, `CastException`. *Test:* each is caught in a run test.

## Phase 12 — Lambdas, closures, and anonymous classes

- [x] **T12.1** Functional-interface detection (§12.3). *Test:* unit tests, including inherited and default methods.
- [x] **T12.2** Lambdas with target typing and parameter-type inference, in expression and block forms. *Test:* run tests; error tests for lambdas without a functional target.
- [x] **T12.3** Closure conversion: an environment object per lambda; capture by reference, moving captured variables that are modified to the heap (§18.2); capturing `this`. *Test:* run tests where a lambda changes a captured counter.
- [x] **T12.4** Anonymous classes implementing interfaces or extending classes, including capture. *Test:* example 14.
- [x] **T12.5** Exclude variables modified by lambdas from null narrowing (§7.3). *Test:* error test.
- [x] **T12.6** Example 05 passes. *Test:* example test.

## Phase 13 — Generics

- [x] **T13.1** Generic classes, interfaces, structs, and functions, with type parameters in scope. *Test:* run tests.
- [x] **T13.2** Constraints with `extends` and `&`, checked at use sites. *Test:* error tests for unsatisfied constraints.
- [x] **T13.3** Type-argument inference for generic calls and `<>` diamond construction. *Test:* run tests; error test when inference fails.
- [x] **T13.4** Explicit generic calls (`max<string>(...)`). *Test:* run tests.
- [x] **T13.5** Monomorphization with an instantiation cache and mangled names. Report an error for unbounded instantiation (for example `T` creating `Box<Box<T>>` recursively). *Test:* IR snapshots; error test.
- [x] **T13.6** Invariance and nullable type arguments (§7.4, §15.5). *Test:* error tests.
- [x] **T13.7** Generic types with primitives store them unboxed. *Test:* IR snapshot of `Box<integer>`.
- [x] **T13.8** Move `print` and `println` from the intrinsic to generic functions in `lynx:core`. *Test:* all existing run tests still pass.
- [x] **T13.9** Example 07 passes. *Test:* example test.

## Phase 14 — Modules and packages

- [x] **T14.1** Module graph built from the entry file, with specifier resolution: `lynx:` from the toolchain's `lib/stdlib`, relative paths with `.lynx` required, packages from the build plan (§19.2). *Test:* multi-file fixtures under `tests/run/<name>/`.
- [x] **T14.2** All import forms, exports, default exports, and re-exports. *Test:* examples 08 and 09 with fixture modules.
- [x] **T14.3** Visibility: non-exported declarations are private; read-only exported variables; error when an export exposes a non-exported type. *Test:* error tests.
- [x] **T14.4** Name conflicts between imports and the `as` fix. *Test:* error test.
- [x] **T14.5** Import cycles, and module initialization ordered by initializer dependencies, with the cycle error (§19.6). *Test:* run test printing initialization order; error test for a cyclic initializer.
- [x] **T14.6** The prelude imported implicitly into every module; shadowing prelude names. *Test:* run tests.
- [x] **T14.7** Compile whole programs from source first. Write down when per-package metadata becomes necessary (for compile speed) as a follow-up. *Test:* a 50-module generated project compiles.

## Phase 15 — Annotations

- [x] **T15.1** `annotation` declarations with elements, `default` values, and the element-type restrictions (§22.2). *Test:* error tests for invalid element types and methods with bodies.
- [x] **T15.2** Annotation uses: marker, single `value`, and named forms, with constant evaluation of values and required elements. *Test:* run tests; error tests for missing and unknown elements.
- [x] **T15.3** `@Target` and `@Retention` checking, duplicate annotations, and the error for `RUNTIME` retention (§22.3). *Test:* error tests.
- [x] **T15.4** Declare `Override`, `Deprecated`, `Target`, `Retention`, `ElementType`, and `RetentionPolicy` in `lynx:core` source; switch `@Override` checking (T8.7) to the real declaration. *Test:* existing `@Override` tests still pass.
- [x] **T15.5** `@Deprecated` warnings at every use, including from other modules. *Test:* error tests expecting warnings.
- [x] **T15.6** `lynxc list-tests --plan <file>`: prints `@Test` functions as JSON for Den. *Test:* snapshot of the JSON.
- [x] **T15.7** Example 20 passes. *Test:* example test.

## Phase 16 — Standard library

- [x] **T16.1** `lynx:core`: `Object`, string and numeric methods, wrapping/checked/saturating arithmetic, `Iterable`, `Iterator`, `Comparable`, `Closeable`, functional interfaces. *Test:* run tests; library tests use `TestRunner` from `lynx:testing` until `den test` runs `@Test` functions (T17.8).
- [x] **T16.2** For-each over `Iterable<T>`, and `string.chars()`. *Test:* run tests.
- [x] **T16.3** `lynx:collections`: `List<T>`, `Map<K, V>` (hash map using `hashCode` and `equals`), `Set<T>`. *Test:* library tests, including growth, removal, and iteration order rules.
- [x] **T16.4** `lynx:strings`: `StringBuilder`, formatting, number parsing. *Test:* library tests.
- [x] **T16.5** `lynx:math`. *Test:* library tests.
- [x] **T16.6** Runtime platform layer for files (Win32 and POSIX), then `lynx:filesystem`: read, write, open, directories, paths, and the `IOException` family. *Test:* tests using temporary directories on all three platforms.
- [x] **T16.7** `lynx:testing`: `@Test`, `assertEquals`, `assertTrue`, `assertThrows`, and a test runner entry point. *Test:* a failing assertion reports the expected and actual values.
- [x] **T16.8** Examples 10 and 19 pass. *Test:* example tests.
- [x] **T16.9** `lynx:json` (parse and serialize). *Test:* library tests against a JSON conformance suite.

## Phase 17 — Den (Go)

Can start once Phase 5 is complete.

- [x] **T17.1** Commands with cobra: `new`, `build`, `run`, `test`, `clean`, `add`, `remove`, `update`, `publish`, `--version`, `--help`. *Test:* testscript for help output.
- [x] **T17.2** `lynx.yaml` parsing and validation with `go.yaml.in/yaml/v4`: PascalCase keys, defaults, unknown-key errors with line numbers. *Test:* table-driven tests of valid and invalid files.
- [x] **T17.3** Project discovery (search upward for `lynx.yaml`) and `den new` templates. *Test:* testscript creating and building a project.
- [x] **T17.4** Storage: global and project modes, `LYNX_HOME` precedence, directory layout (Architecture §7). *Test:* tests with temporary home directories, including Windows paths.
- [x] **T17.5** Toolchain discovery: `lynxc` next to `den`, then on `PATH`; version compatibility check. *Test:* tests with fake `lynxc` binaries.
- [x] **T17.6** Write `build-plan.json`, run `lynxc`, render its JSON diagnostics, and map exit codes. *Test:* testscript with a real `lynxc`, for success and for a compile error.
- [x] **T17.7** `den run` (builds, then runs with arguments, forwarding the exit code) and `den clean`. *Test:* testscript.
- [x] **T17.8** `den test`: `lynxc list-tests`, build a test runner, report passes and failures. *Test:* testscript with passing and failing tests.
- [x] **T17.9** Dependencies from local paths. *Test:* testscript with two local packages.
- [x] **T17.10** Dependencies from git repositories, at tags or commits. *Test:* test using a local bare git repository.
- [x] **T17.11** Version resolution. Recommended: minimal version selection (as in Go modules), which is simple and reproducible. *Test:* table-driven resolver tests, including conflicts.
- [x] **T17.12** `lynx.lock`: deterministic output, SHA-256 integrity hashes, verification on every build. *Test:* the same inputs produce a byte-identical lock file; a tampered package fails verification.
- [x] **T17.13** `den add`, `den remove`, `den update`, editing `lynx.yaml` while preserving comments (yaml v4 node API). *Test:* golden files of edited YAML.
- [x] **T17.14** Build caching with the keys from Architecture §9; skip unchanged builds. *Test:* second build reports "up to date"; changing a source file rebuilds.
- [x] **T17.15** Registry protocol design document, then a registry client with a fake server (`httptest`), then `den publish`. *Test:* client tests against the fake registry.
- [x] **T17.16** Example 12 drives a real build. *Test:* testscript.

## Phase 18 — LLVM backend

- [x] **T18.1** Build or install LLVM with `llvm-config` (CODE.md §3.5) on every CI platform, with caching. *Test:* CI job builds `lynx_codegen_llvm`.
- [x] **T18.2** Lower Lynx IR to LLVM IR for everything the C backend supports, sharing the runtime ABI. *Test:* LLVM module verification on every run test.
- [x] **T18.3** Emit object files for the host target and link with the system linker. *Test:* all run tests pass with `--backend llvm`.
- [x] **T18.4** Zero-cost exceptions: landing pads and a personality function in the runtime, replacing `setjmp` for this backend. *Test:* all exception tests pass.
- [x] **T18.5** Optimization pipeline for Release builds. *Test:* benchmark suite shows no regressions against the C backend.
- [x] **T18.6** Debug information (DWARF, and CodeView on Windows). *Test:* a debugger can set a breakpoint on a Lynx source line (manual check documented in the test plan). Automated since Phase 22: `crates/lynxc/tests/debugger.rs` stops `lldb` or `gdb` on a Lynx line and reads its variables.
- [x] **T18.7** Differential testing: every run test executes under the IR interpreter, the C backend, and the LLVM backend, in Debug and Release. *Test:* harness mode in CI.
- [x] **T18.8** Cross-compilation for the release targets (x64 and ARM64 on each OS). *Test:* CI builds for each target.
- [x] **T18.9** Make LLVM the default backend for Release builds. *Test:* full suite.

## Phase 19 — Async and concurrency

- [x] **T19.1** `Task<T>`, `async` functions lowered to state machines, `await`, exceptions passing through `await`, and tasks starting immediately (§21.1). *Test:* run tests with a deterministic single-threaded executor.
- [x] **T19.2** Runtime executor: single-threaded first, then a thread pool; `async main`. Register threads with the GC. *Test:* stress test with 100,000 tasks. *Done as decided for Phase 19:* an event loop per thread (written in Lynx, in lynx:core) plus real threads (T19.5); a thread-pool executor stays open (Specification §21.5).
- [x] **T19.3** `task.wait()`, and the warning for using it inside `async` functions. *Test:* run and warning tests.
- [x] **T19.4** `lynx:async`: `Task.all`, `Task.delay`, timers. *Test:* library tests. *Done as* the functions `all` and `delay` and the class `Timer`, since `Task` itself is in lynx:core.
- [x] **T19.5** `lynx:threading`: threads, mutexes, atomics. Write down the data-race rules (open in Spec §21.2) before this task. *Test:* library tests.
- [x] **T19.6** `lynx:networking`: non-blocking sockets on IOCP (Windows), kqueue (macOS), and epoll (Linux). *Test:* loopback echo-server tests on all three platforms.
- [x] **T19.7** `lynx:http` client and server. Decide how TLS is provided before starting. *Test:* tests against a local server; example 11 against a local endpoint.

## Phase 20 — Programmatic builds

- [x] **T20.1** Build API module (`LynxBuildContext`, `LynxBuildInformation`, `BuildTask`, `BuildTaskContext`). *Test:* library tests. *Done:* `lynx:build`, which build files see without importing it (`tests/run/build_api.lynx`).
- [x] **T20.2** Den compiles `lynx.build.lynx`, caches the executable, runs it, and reads the JSON it prints (Architecture §8.2). *Test:* testscript. *Done:* `lynxc build --build-script` with `--dep-file`, so the program is built again when the build file or a module it imports changes (`build_script.txtar`).
- [x] **T20.3** Run tasks in dependency order, stopping on the first failure; detect dependency cycles. *Test:* testscript with failing and cyclic tasks. *Done:* each task runs as `<program> run <task>` (`build_tasks.txtar`, and unit tests of the order).
- [x] **T20.4** Notice before running a build script for the first time; `lynx.build.lynx` takes precedence over `lynx.yaml`. *Test:* testscript.
- [x] **T20.5** Example 13 drives a real build. *Test:* testscript.

## Phase 21 — Installers and releases

A first installer can be produced as soon as Phase 5 and T17.1 to T17.7 work.

- [x] **T21.1** `cargo xtask dist`: Release builds of `lynxc` and the runtime, `go build` of Den, staged in the layout from Architecture §10 with the standard library and license. *Test:* script checks that every expected file exists in the staged directory.
- [x] **T21.2** One version number for everything: read from the workspace `Cargo.toml`, passed to Den with `-ldflags "-X main.version=..."`. *Test:* `lynxc --version` and `den --version` match.
- [x] **T21.3** Windows installer `installers/windows/lynx.nsi`: Modern UI pages, choice between current user and all users, install to the directories in Architecture §10, `Path` edited with the EnVar plugin, an uninstaller registered in "Apps & features", a check for the Visual C++ build tools with instructions if missing, x64 and ARM64 builds. *Test:* T21.8.
- [x] **T21.4** macOS installer: a universal binary (`lipo`) or one package per architecture, `pkgbuild` component package, `productbuild` distribution, a `postinstall` script writing `/etc/paths.d/lynx`, an uninstall script, and a check for Xcode Command Line Tools. *Test:* T21.8.
- [x] **T21.5** Linux packages `installers/linux/nfpm.yaml`: `.deb`, `.rpm`, and Arch packages (the `.apk` was dropped: Alpine needs a musl build), installing to `/usr/lib/lynx` with links in `/usr/bin`, depending on a C compiler; plus a `.tar.gz` with an `install.sh`. *Test:* T21.8.
- [ ] **T21.6** Code signing: Authenticode for Windows binaries and the installer; Developer ID signing and notarization for macOS. Keys stored as CI secrets. *Test:* CI verifies signatures (`signtool verify`, `spctl --assess`). *Not done:* the signing steps are in place but untested, since there are no certificates yet; until then SmartScreen and Gatekeeper warn about the installers.
- [x] **T21.7** Release workflow on a version tag: build every target, build installers on their own OS, generate `SHA256SUMS`, publish a GitHub Release. *Test:* a dry-run tag on a fork produces all artifacts. *Done:* `release.yml` with `publish=false` is the dry run (on Namespace runners, GitHub ones as fallback); LLVM comes prebuilt from the `llvm-23.1.7` prerelease (`llvm.yml`). Publishing itself runs only on a real `v*` tag.
- [x] **T21.8** Installer smoke tests on clean CI machines: silent install (`/S` on Windows), open a new shell, run `lynxc --version`, `den new hello`, `den run`, then uninstall and check that files and the `Path` entry are gone. *Test:* this is the test, for every installer.
- [x] **T21.9** Package-manager listings: winget manifest, Homebrew tap, optionally a scoop bucket. *Test:* install through each one in CI. *Done:* winget, Homebrew, and Scoop each install, run, and uninstall from a local server in CI (winget with SmartScreen and the download warning turned off, since the setup is unsigned). Submitting to winget and pushing the tap and bucket need `WINGET_TOKEN` and `PACKAGES_TOKEN`.
- [x] **T21.10** `lynxup`, which updates an installed toolchain the way it was installed (Architecture §10). *Test:* unit tests for each kind of installation, a changed download, and a failed update; the smoke tests of every installer run `lynxup update --force` against a local server.

## Phase 22 — Developer experience

- [x] **T22.1** VS Code extension with a TextMate grammar for syntax highlighting. *Test:* grammar snapshot tests on the example files. *Done:* `editors/vscode`, with snapshots in `test/snapshots` (`npm test`; a CI job), a test that the grammar names every keyword, a client that starts `lynx-lsp`, and a debug runner: the `lynx` launch type builds with the LLVM backend's debug information and starts CodeLLDB or the C/C++ debugger.
- [x] **T22.2** `lynxc fmt` using the source printer (T2.10). *Test:* formatting is idempotent on every test file. *Done:* the printer keeps comments, blank lines, literals, parentheses, and written line breaks, and wraps lines over 100 columns; `fmt` checks that the program and comments are unchanged before writing (`lynx_syntax/tests/format.rs` formats every Lynx file in the repository twice).
- [x] **T22.3** `lynxc --explain E0001` for every error code. *Test:* every registered code has an explanation. *Done:* `crates/lynx_diagnostics/explanations/`; the crate does not build without one per code, and the language tests compile each explanation's examples (`explain::E0103`).
- [x] **T22.4** Language server (`lynx-lsp`, Rust, reusing the front end): diagnostics, go to definition, hover types, completion. *Test:* LSP protocol tests with recorded sessions. *Done:* `crates/lynx_lsp`, also with formatting; sessions in `tests/sessions/`, and VS Code integration tests. Also import completion, auto-import and import quick fixes, signature help, references, rename, symbols, folding, semantic tokens, and inlay hints. Packages come from `den metadata`. The installers ship `lynx-lsp`.
- [x] **T22.5** LynxDoc: `/** ... */` comments with `@param`, `@return`, `@throws`, `@see`, `@since`, `@deprecated`, `@example`, `{@link}`, and `{@code}` (Specification §3.2); warnings for wrong tags (E0151); documentation in the language server's hovers and completions; `lynxc doc` and `den doc` writing HTML pages, and `lynxc doc --stdlib`; the standard library is documented (`lynx_sema/tests/stdlib_docs.rs` requires every public declaration to be). *Test:* the parser's unit tests, `tests/errors/doc_comments.lynx`, a recorded LSP session, page snapshots with every link checked, and `doc.txtar`.

## Phase 23 — Performance and a precise garbage collector

- [x] **T23.1** Benchmark suite in `tests/bench`, with equivalent C, Rust, Go, and Java programs for comparison. *Test:* results tracked per commit in CI.
  - `cargo xtask bench --compare` builds and times all six benchmarks in every language, checks that their outputs match, and with `--json` writes the results. The Linux CI job uploads them as the artifact `bench-<commit>` and adds the table to the job summary.
- [x] **T23.2** Optimizations: devirtualization of `final` methods, bounds-check and null-check elimination, escape analysis with stack allocation (Architecture §3). *Test:* IR snapshots and benchmark gains.
  - `crates/lynx_ir/src/opt.rs`, over the whole program. `tests/run/optimizations.lynx` covers each case, and its IR snapshot shows them. Benchmarks with the LLVM backend: `objects` went from 430 to 65 ms (its shapes live on the stack), and `collections` from 156 to 88 ms.
- [x] **T23.3** Precise, generational garbage collector with LLVM stack maps, replacing Boehm for the LLVM backend (Architecture §6). *Test:* the full suite plus GC stress tests; pause times measured.
  - Built with a precise heap and conservatively scanned stacks instead of stack maps, so it does not move objects (`runtime/src/lynx_gc.c`).
  - Every language test also runs as `@llvm-gc`, collecting every 100 allocations and checking each minor collection against a full trace. `tests/run/gc.lynx` covers the write barrier, arrays, substrings, and four threads allocating at once.
  - `LYNX_GC_STATS=1` measures pauses. On `binarytrees`, the benchmark went from 591 ms with Boehm to 232 ms, with 85 collections pausing 54 ms in all (longest 12 ms).

## Phase 24 — Self-hosting

- [x] **T24.1** Port the lexer and parser to Lynx and check them against the Rust versions on every test file. *Test:* differential tests between the two implementations.
  - `compiler/src/` (token, lexer, ast, parser, dump, main). `lynxc dump-syntax` (`crates/lynx_syntax/src/dump.rs`) prints a file's tokens, syntax tree with byte spans, and syntax errors in a canonical form. The Lynx front end prints the same form, and `crates/lynxc/tests/selfhost.rs` requires the two to match for every Lynx file in the repository.
- [x] **T24.2** Port the rest of the compiler to Lynx. *Test:* the full suite passes with the Lynx-written compiler.
  - Ported in three stages, each checked against the Rust compiler by a hidden `lynxc` command: the program loader and type checker (`dump-check`: diagnostics and the type of every expression), lowering, pruning, async lowering and the optimizer (`dump-ir`, debug and release), and the C backend (`dump-ir --c`). `crates/lynxc/tests/selfhost.rs` requires identical output on every test and example program, including the compiler itself.
  - `compiler/src/main.lynx build` and `run` compile with the C backend for the host. The C compiler comes from `LYNX_CC` and `LYNX_CC_FLAVOR` (`gnu` or `msvc`), the runtime sources from `LYNX_RUNTIME`, and the compiled runtime is cached under `LYNX_CACHE_DIR`. `lynx_compiler_passes_the_language_suite` builds and runs every `tests/run` and example program with it, checked exactly as `lang.rs` checks `lynxc`. Programs that need a Den build plan are skipped; the error tests are covered by the `dump-check` comparison.
  - The Lynx compiler has only the C backend and does not read Den build plans, render diagnostics for people, or check that files are valid UTF-8.
  - The port needed `lynx:system` (environment variables) and `lynx:process` (running programs), and found five bugs in the Rust compiler, each fixed with a test: subclasses declared before their superclass, `?.` on values that cannot be null, a panic after E0143, default methods of generic interfaces, and ambiguous calls of their implementations.
- [x] **T24.3** Bootstrap chain in CI: the Rust compiler builds compiler stage 1 from Lynx source, stage 1 builds stage 2, and stages 1 and 2 produce identical output. *Test:* CI bootstrap job.
  - `cargo xtask bootstrap` (`xtask/src/bootstrap.rs`), the Bootstrap step of CI's Rust job on Windows, Linux, and macOS. `lynxc` builds `compiler/src/main.lynx` (stage 1), stage 1 builds stage 2, and the two must print byte-identical IR and C for the compiler's own source in debug and release mode. Stage 2 then builds stage 3, which must match it again, and builds and runs `docs/examples/01-hello-world.lynx`.
  - The stages find the host C compiler through the hidden `lynxc c-compiler`, which prints what `lynx_driver` finds (`LYNX_CC`, `LYNX_CC_FLAVOR`, and MSVC's `INCLUDE`, `LIB`, and `PATH`). Outputs are kept in `target/bootstrap`.

## Phase 25 — Annotation processors

Compile-time code generation from annotations, designed in [AnnotationProcessors.md](AnnotationProcessors.md). Can start once Phase 16 is complete (it needs `lynx:json`, `lynx:collections`, and for-each over `Iterable`).

- [x] **T25.1** Outline checking: a checker mode that checks every module's declarations and signatures without bodies, recording types that do not exist yet as unresolved instead of reporting them. *Test:* unit tests, including a signature that names a type generated later.
  - `lynx_sema::check_outline`; `Checked::unresolved_types` holds the types that were not found.
- [x] **T25.2** The declaration model and its versioned JSON form, `schemas/processor-model.schema.json` (§6.2). *Test:* snapshot of the model of a sample program, validated against the schema.
- [x] **T25.3** `lynx:compiler`: `AnnotationProcessor`, `@Processor`, the model classes, `ProcessingContext`, and `SourceBuilder`, decoding and encoding with `lynx:json`. *Test:* library tests.
- [x] **T25.4** Interpreter limits: a step budget and an allocation limit, with E0152 and a stack trace when exceeded. *Test:* run tests of an endless loop and of unbounded allocation in a processor.
  - The interpreter has had runtime functions since Phase 16, so it is not hermetic by itself: `interp::run_sandboxed` allows only the functions in `natives::sandboxed`.
- [x] **T25.5** Processing: find `@Processor` annotations, build and lower the processor program, run rounds, and add generated units to their modules with shared names and imports; the ten-round limit. *Test:* run tests with a builder processor and a processor whose output is processed in a second round; error tests for name clashes and for a round limit.
  - `crates/lynx_driver/src/processors.rs`, called by `load_program`, so every command and the language server use it. Tests: `crates/lynx_driver/tests/processors.rs` and `tests/run/processors`.
- [x] **T25.6** Diagnostics: `context.error` and `warning` (E0153), errors located in generated units with a note naming the annotated declaration. *Test:* error tests in multi-file fixtures.
- [x] **T25.7** Keeping processors out of programs: `lynx:compiler` is an error in code reachable from `main`, and processor classes are pruned. *Test:* error test; IR snapshot of a program that uses a processor.
- [x] **T25.8** `lynxc expand` and `lynxc build --emit-generated <dir>`. *Test:* CLI test comparing the expanded text.
- [x] **T25.9** Caching of processor output by the hash of the processor program and the model. *Test:* a second build reruns no processor (counted in a debug log).
  - Keyed by the processor modules' sources instead of their IR, so a cached build does not check or lower them. `LYNX_PROCESSOR_LOG=1` is the log.
- [x] **T25.10** Example 22, a `@Json` processor for a struct, and the specification: §22.6, and §22.5 and §26 without the proposal. *Test:* example test.

## Phase 26 — Memory as fast as C and Rust

The goal: on Linux CI, every benchmark in `tests/bench` within 1.1 times the slower of C and Rust, and `binarytrees` faster than both. Builds on Phase 23. It does not depend on Phase 25's code, only comes after it.

**Where it stands** (medians of five CI runs on `main`, 30 December 2026, Lynx 0.1.4):

| Benchmark | Lynx | C | Rust | Lynx / the slower of the two | Peak memory, Lynx and C |
|---|---|---|---|---|---|
| `binarytrees` | 68.9 ms | 129.6 ms | 139.3 ms | 0.49 | 52 and 9.4 MiB |
| `collections` | 10.5 ms | 7.2 ms | 7.6 ms | **1.4** | 4.6 and 2.4 MiB |
| `fib` | 45.8 ms | 45.3 ms | 45.7 ms | 1.0 | 2.3 and 1.5 MiB |
| `mandelbrot` | 250.5 ms | 251.6 ms | 250.5 ms | 1.0 | 2.2 and 1.3 MiB |
| `maps` | 19.6 ms | 30.4 ms | 67.3 ms | 0.29 | 9.3 and 7.3 MiB |
| `objects` | 25.6 ms | 49.0 ms | 64.1 ms | 0.40 | 2.3 and 1.3 MiB |
| `oldheap` | 28.9 ms | 24.2 ms | 24.2 ms | **1.2** | 42 and 15 MiB |
| `sieve` | 125.9 ms | 119.3 ms | 117.6 ms | 1.06 | 52 and 49 MiB |
| `threads` | 10.6 ms | 13.2 ms | 17.1 ms | 0.62 | 12 and 1.5 MiB |

**What is left,** none of it urgent:

- `collections` and `oldheap` miss the goal for time. Growing arrays in place is the next step for `collections`.
- Memory (T26.3): programs with many objects use three to eight times as much as C.
- The profile's parts do not add up for `binarytrees` (T26.1), which T26.4 would need to show its gain.
- Pauses: up to about 6 ms while a large heap is filled, not 2 ms (T26.9), and marking is 1.9 times as fast with four threads, not 2.5 (T26.8).
- T26.6 and T26.7, a collector that moves objects, are not planned: measured, it would not have helped these programs.

Before this phase, as the median of five CI runs in December 2026:

| Benchmark | Lynx | C | Rust | Java | What costs the time |
|---|---|---|---|---|---|
| `binarytrees` | 169 ms | 131 ms | 141 ms | 89 ms | Allocation and marking. Pauses are about a third of the run. Java's copying young generation shows that a collector can beat `malloc` here. |
| `collections` | 65 ms | 7.5 ms | 7.6 ms | 106 ms | Not the collector, which pauses for 2 ms. A growing `integer[]` written by hand in Lynx takes as long as C's list (24 and 26 ms on one Windows machine); the same work through `List<integer>` takes 69 ms. |
| `objects` | 60 ms | 49 ms | 67 ms | 77 ms | Not measured yet: its shapes already live on the stack. |

After T26.1 to T26.5, on Linux CI (two runs of the pull request; the second also has the `unset` arrays of T26.3):

| Benchmark | Lynx | C | Rust | Lynx / the slower of the two |
|---|---|---|---|---|
| `binarytrees` | 67, 73 ms | 129, 123 ms | 138, 145 ms | 0.49, 0.50 |
| `collections` | 15.4, 14.6 ms | 7.3, 7.4 ms | 7.4, 7.6 ms | 2.1, 1.9 |
| `fib` | 41, 39 ms | 45, 44 ms | 45, 44 ms | 0.90, 0.90 |
| `mandelbrot` | 250, 240 ms | 251, 239 ms | 250, 239 ms | 1.0, 1.0 |
| `maps` | 21, 21 ms | 30, 32 ms | 66, 66 ms | 0.32, 0.32 |
| `objects` | 27, 25 ms | 50, 47 ms | 63, 67 ms | 0.42, 0.36 |
| `oldheap` | 41, 49 ms | 22, 36 ms | 23, 36 ms | 1.7, 1.3 |
| `sieve` | 119, 151 ms | 117, 147 ms | 114, 153 ms | 1.0, 1.0 |
| `threads` | 9, 16 ms | 13, 14 ms | 17, 17 ms | 0.54, 0.95 |

`collections` and `oldheap` still miss the goal. In `collections` the collector takes almost no time (0.6 of 15 ms): what is left is the program's own code and the runtime's array copies.

- [ ] **T26.1** Measure first: `cargo xtask bench --profile` splits each Lynx run into allocation, marking, sweeping, and the program's own code, and reports peak memory beside C, Rust, Go, and Java. Add benchmarks for a long-lived heap with many old-to-young stores, for several threads allocating at once, and for `Map`. *Test:* the parts add up to the total within 5%; CI keeps the numbers per commit.
  - Built, and CI passes. `LYNX_GC_PROFILE=1` counts the cells given out and multiplies them by a cost measured at startup, because an inlined allocation is too short to time. The parts were within 5% of the unprofiled time on a quiet machine. On CI they are for every benchmark except `binarytrees`, where the estimate for allocation is too high, so the command prints a note instead of failing. New benchmarks: `oldheap`, `threads`, and `maps`.
- [x] **T26.2** `List` as fast as an array: an intrinsic array copy (`memmove`, with one write barrier for the whole array) for `grow`, `insert`, and `removeAt`; `add` inlined with growing kept out of line; and fields such as `items` and `count` kept in registers across a loop when nothing in it can change them. *Test:* IR snapshots; `collections` within 1.25 times the same program written with an array.
  - Built, and CI passes. `copyArray` in the library (`Inst::ArrayCopy`), `!tbaa` metadata, and functions that only throw or copy arrays kept out of line. The loop of `collections` takes 1.08 times as long as with an array written by hand (Windows).
- [ ] **T26.3** Compact element storage: `List<integer>` and the other lists of non-null elements store plain elements, not `T?` with a presence flag. *Test:* `collections` uses at most 1.1 times C's peak memory; the language tests pass on both backends.
  - Partly: `List` and `Map` store plain elements, and all tests pass. The memory target is not met: on Linux CI, `collections` peaks at 4.6 MiB and C at 2.4. Arrays of `List` and `Map` whose elements hold no pointers are not zeroed when they reuse memory.
- [ ] **T26.4** Allocation inlined into compiled code: the size class is chosen at compile time, the fast path is a few instructions without a call, and fields the constructor always sets are not zeroed first. *Test:* IR snapshots; the allocation part of `binarytrees` at least halves.
  - Partly: inlined, in `new_object` of the LLVM backend. Objects no longer take a number from a counter all threads share (Specification §11.4), which made `threads` 7 times as fast. New objects are still zeroed completely, and halving the allocation part has not been shown.
- [x] **T26.5** Sweep when memory is needed instead of during the pause: after marking, each block is swept by the thread that next allocates from it. *Test:* the suite as `@llvm-gc`; the sweeping part of a pause is gone from `LYNX_GC_STATS`.
  - Built, and CI passes. Freeing cells is out of the pause. Finding the blocks to sweep and giving empty ones back is still in it: 8 of 26 ms on `binarytrees`.
- [ ] **T26.6** (Not planned.) Precise stacks: LLVM stack maps for compiled frames, with safepoint polls at loop back edges and calls, and handles for the runtime's own C frames. Conservative scanning stays available with `LYNX_GC_CONSERVATIVE=1`, to compare. *Test:* the suite as `@llvm-gc` with collections at every safepoint; polls cost at most 2% on `sieve` and `mandelbrot`.
  - Checked with LLVM 23.1, not built: `rewrite-statepoints-for-gc` crashes on a function with a Windows `catchpad`. A hand-written `gc.statepoint` works there, also as an `invoke`, when the pointers a handler needs are in stack slots listed in `gc-live`. On Linux the pass works if the landing pad has type `token`.
- [ ] **T26.7** (Not planned.) A moving young generation: each thread allocates by advancing a pointer in its own nursery, and a minor collection copies the survivors into the old blocks, so dead objects cost nothing. Settles what happens to pointers into objects (substrings) and objects passed to `native` functions, which must not move: an object that a stack, a register, or runtime memory may point to is pinned, and stays where it is for that collection. *Test:* a verify mode that fills the old nursery with a pattern after each collection; `binarytrees` faster than C and Rust.
  - Not built, and measured first: `binarytrees` is already faster than C and Rust without it. In `oldheap` more than half of the new bytes survive each minor collection (4.5 of 8 MiB), so copying them would cost more than marking them. Waiting longer between collections while many objects survive (`gc_young`, 8 to 32 MiB) took `oldheap` from 100 to 64 ms on Linux instead, for 5 MiB more memory.
- [ ] **T26.8** Marking on several threads, with work stealing, for full collections of large heaps. *Test:* the suite as `@llvm-gc` with four markers; a full collection of a 1 GiB heap at least 2.5 times as fast with four threads as with one.
  - Partly: built, and used by background cycles and longer pauses. With 1 GiB live and `LYNX_GC_CONCURRENT=0`, a full pause takes 152 ms with one thread and about 80 with four: 1.9 times as fast, not 2.5. Full collections of large heaps now run in the background, so this decides less than it did.
- [ ] **T26.9** Short pauses: old objects are marked while the program runs, so only the roots are scanned in a pause. *Test:* the longest pause with a 1 GiB heap stays under 2 ms; `binarytrees` loses at most 5%.
  - Built, without a new barrier or safepoints (Architecture §6). With 1 GiB of small objects live, the longest pause went from 144 to about 6 ms on Linux, and from 387 to about 6 ms on Windows (release 0.1.2); 99% of the pauses on Linux were under about 3 ms. The longest ones are while the program builds the heap and every new object survives. So the 2 ms goal is not met for every pause. `binarytrees` is as fast as before. `tests/run/gc_concurrent.lynx` and `crates/lynxc/tests/gc.rs` move old objects between threads during cycles, and fail when marking the roots, scanning remembered objects, or looking at stored pointers is broken on purpose.
- [x] **T26.10** Escape analysis that follows objects into calls and fields, so more of them live on the stack or are replaced by their fields. *Test:* IR snapshots; `objects` allocates nothing on the heap and is within 1.1 times C.
  - Partly: a call of a function that only creates an object and returns it, such as `iterator()`, is replaced by its body, and calls on an object whose class is known are direct. The iterator of a `for` loop then lives on the stack, and iterating over a `List` is as fast as over C's array.
  - The test is met: `objects` creates ten million objects, allocates none of them on the heap, and takes 0.52 times as long as C. Objects that are stored in fields of others still go to the heap.
- [x] **T26.11** Hold the gain: CI fails when a benchmark's ratio to C, as the median of the last five runs, gets more than 10% worse. One run is not enough, because shared machines vary: `sieve` alone ranged from 97 to 136 ms. Update the numbers on lynxlang.dev. *Test:* a change that slows `List.add` down on purpose fails the check.
  - Built: `cargo xtask bench --base REV` and `--history DIR` (`tests/bench/README.md`). One change to the plan: a pull request is compared with the base commit's compiler on the same machine, because the median of five runs would only move after the third slow run on `main`. With `List.add` slowed down, `collections` is 49% slower and the check fails. lynxlang.dev shows the medians of five runs on `main` since 31 December 2026.

## Phase 27 — Low-level code

Pointers, the address-of operator, and memory that the program allocates and frees itself, for C libraries, hot code, and data layouts that the garbage collector gets in the way of. Safe Lynx stays exactly as it is: all of this is off until the build file turns it on.

```
// project.lynxb
build.allowUnsafe = true
```

```java
import * as Memory from "lynx:memory";

unsafe void fill(integer* start, usize count, integer value)
{
    for (usize i = 0; i < count; i++)
    {
        *(start + i) = value;     // or start[i]
    }
}

void main()
{
    integer total = 5;
    unsafe
    {
        integer* at = &total;     // the address of `total`
        *at += 1;                 // 6

        integer* block = Memory.allocate<integer>(16);
        fill(block, 16, *at);
        Memory.free(block);
    }
}
```

[LowLevel.md](LowLevel.md) has the design and what was decided. Two things are needed for unsafe code, on purpose: the build option says that a project has it, and `unsafe` says where, so that a reader can find every place that can corrupt memory. The option covers the project's own code only: a package that uses unsafe code has the option in its own build file, and Den asks the user about it, or only says so (`den config unsafe-packages`).

- [ ] **T27.1** Settle the design, and write it in the specification (a new chapter, with §9, §23, and §24.3): pointer types and `Pointer<void>`-like untyped ones, null pointers and `?`, what `&` can be applied to (locals, struct fields, array elements, and not objects), pointer arithmetic, conversions with `as`, what `unsafe` allows, and which mistakes are undefined behavior. `&` is also the bitwise operator, and `a * b;` can be read as a declaration, so the grammar says how both are told apart. *Test:* Grammar.md parses every example in the chapter.
- [ ] **T27.2** `build.allowUnsafe` in `project.lynxb`, in the fixed part; Den passes it to `lynxc` in the build plan, per package; `lynxc --allow-unsafe` for single files. *Test:* unsafe code without the option is an error that names the option and the file to put it in; a dependency's option does not turn it on for the project, or the other way round.
- [ ] **T27.2b** The setting `unsafe-packages` of `den config`, `ask` or `allow` (the command itself exists): Den asks before a project gets a package with unsafe code, and keeps the answer in `lynx.lock`. *Test:* `den add` with yes and no; a package that brings another one; a package that gets unsafe code in a new version; no question for what is in the lock file; an error where nobody can answer.
- [ ] **T27.3** `unsafe` blocks and functions, pointer types, `&`, and `*` in the lexer, parser, printer, and type checker, with error codes and their explanations. Calling an `unsafe` function takes an `unsafe` block. *Test:* parser snapshots, formatter tests, and compile-fail tests for each rule.
- [ ] **T27.4** Reading, writing, indexing, and pointer arithmetic in the IR and in both backends, with struct layouts as in C. A local whose address is taken stays in memory, and the optimizer does not assume that it knows its value. *Test:* the same programs print the same with the C and LLVM backends, in debug and release builds, and under AddressSanitizer.
- [ ] **T27.5** `lynx:memory`: `allocate<T>(count)`, `allocateZeroed`, `reallocate`, `free`, `copy`, `move`, `set`, `compare`, `sizeOf<T>()`, `alignOf<T>()`, and `stackAllocate<T>(count)`. Only types without references into the collected heap can be stored in such memory, which the compiler checks. *Test:* each function; storing a `string` or an object in it is an error.
- [ ] **T27.6** Pointers and the garbage collector: `pin (array) { ... }` keeps an array where it is while a pointer into it is used. The collector does not move objects, and T26.7 is not planned; pinning keeps that possible and keeps the array alive. *Test:* the suite as `@llvm-gc`, with pointers into pinned arrays across collections.
- [ ] **T27.7** Pointers in `native` signatures: buffers, out parameters, C strings with conversions both ways, structs by pointer, function pointers for callbacks from C, and linking a library from the build file. Until then the compiler accepts a `string` or an array in a `native` signature and passes Lynx's own object, against §23; whatever is not supported becomes an error. *Test:* a program that uses a small C library (`qsort` with a Lynx callback, and SQLite) on Windows, macOS, and Linux.
- [ ] **T27.8** Finding mistakes: debug builds check null and misaligned pointers, fill freed memory with a pattern, and report blocks that were never freed or were freed twice, with the place that allocated them. Release builds check nothing. *Test:* a program with each mistake stops with a message that names the line.
- [ ] **T27.9** Tools: the language server completes `unsafe`, shows pointer types, and marks unsafe code; a quick fix turns the option on; the docs get a "Low-level code" guide; and den.lynxlang.dev shows which packages use unsafe code. *Test:* recorded sessions, and a registry test.
- [ ] **T27.10** The compiler written in Lynx (`compiler/src`) accepts the same code. *Test:* the bootstrap agrees, and the differential tests cover the new syntax.

## Phase 28 — One build file: `project.lynxb`

A language for build files that replaces both `lynx.yaml` and `lynx.build.lynx`: settings like HOCON, tasks like Gradle's Kotlin files, and ordinary Lynx inside a task. The design is in [BuildFiles.md](BuildFiles.md), and [examples/build-files](examples/build-files/README.md) shows whole files. It does not depend on Phases 26 and 27.

- [x] **T28.1** Settle the design with the examples, and write it in the specification (§24.3, which replaces §24.1 and §24.2 when they go) with its grammar: values, blocks and merging, `let`, `include`, `profile`, `when`, `task`, and what the fixed part (`project`, `dependencies`, `source`, and `output.type`) may contain. *Test:* every example fits the grammar, and says the same as its `lynx.yaml` or `lynx.build.lynx`.
- [x] **T28.2** Parser and checker for the settings in Den, without the compiler: values, dots, `${...}`, lists, merging, and `include`, with every error at its line and column, and a suggestion for unknown names. *Test:* a table of files with their configuration or error; the settings of `lynx.yaml`'s tests give the same result; a fuzz test finds no crash.
- [x] **T28.3** The fixed part: Den reads `project`, `dependencies`, `source`, and `output.type` without running anything, and rejects `env`, `let`, and code in them. A dependency's tasks and code never run. *Test:* a dependency whose build file would create a file does not create it, for `den add`, `den build`, and publishing.
- [x] **T28.4** `profile` with `den build --profile`, `when` with `os` and `arch`, and `env` with `??`. *Test:* each on Windows, macOS, and Linux; what a build used is part of its cache key.
- [x] **T28.5** Tasks: `lynxc` compiles the imports and `run` blocks of a build file, with errors at their place in `project.lynxb`; `den task <name>` and `den tasks`; `before`, `after`, and skipping by `inputs` and `outputs`. *Test:* order, cycles, a failing task, and a task that runs again only after its input changes. The `minecraft-server` example builds.
  - The test uses a stand-in for the example's package `nbt`, which does not exist.
- [x] **T28.6** `den new` writes `project.lynxb`, and `den add`, `remove`, `update`, and `publish` work with it, keeping comments and layout. *Test:* the end-to-end tests of Den, with the new file.
- [x] **T28.7** `den migrate`, and a message with that command when Den finds an old file. *Test:* every `lynx.yaml` in the repository migrates to a file with the same configuration.
- [x] **T28.8** `den fmt` formats build files, and the editor has colors, completion of settings and versions, errors while typing, and "run task" above each task. *Test:* a table of formatted text and of suggestions, a fuzz test, grammar snapshots, and an integration test in VS Code. *Done:* Den answers the editor (`den editor`), since it has the parser; code inside `run` has colors and errors, but no completion.
- [ ] **T28.9** The build plan, the registry, the documentation, the website, and the example projects use the new file; the old ones are removed one release later. *Test:* no test or page mentions `lynx.yaml` except `den migrate`.
  - Partly, since 0.1.4: the guides, the website, and new projects have the new file. Left: the sample project of the VS Code extension, the pages about publishing on den.lynxlang.dev, §24 of the specification, and removing the old files. Packages keep a `lynx.yaml` that Den writes, for older versions of Den.

## Design decisions to make along the way

Each must be settled, and the specification updated, before the task that needs it:

| Decision | Spec | Needed before |
|---|---|---|
| ~~Interface dispatch strategy~~ (decided: per-class interface tables, Architecture §4.1) | §12 | T8.8 |
| ~~Data-race memory model~~ (decided: memory-safe races, §21.3) | §21.3 | T19.5 |
| ~~TLS provider for `lynx:http`~~ (decided: a bundled library, later; HTTP only for now, §21.5) | §21.5 | T19.7 |
| ~~Registry protocol~~ (decided: static files with `index.json`, [Registry.md](Registry.md)) | Architecture §2.2 | T17.15 |
| Mutating struct methods | §13.3 | Optional: `lynx:collections` (T16.3) is built from classes and did not need them |
| Enums with data and pattern matching | §14 | Optional; after Phase 16 |
| String interpolation | §3.5 | Optional; any time after Phase 6 |
| Build files: how long the old files work (Phase 28) | §24 | T28.9 |
| Parameters for tasks, such as `den task image --tag beta` | §24.3 | Optional |
| ~~Unsafe code: pointer syntax, `pin`, C functions, and dependencies~~ (decided: [LowLevel.md](LowLevel.md)) | §9, §23 | T27.1 |
