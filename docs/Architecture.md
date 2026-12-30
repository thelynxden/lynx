# Lynx — Architecture

**Status:** Draft 0.2  
**Language:** Lynx ([Specification.md](Specification.md), [Grammar.md](Grammar.md))  
**Package manager and build orchestrator:** Den  
**Source extension:** `.lynx`  
**Tooling:** [CODE.md](CODE.md)  
**Work plan:** [TASKS.md](TASKS.md)

## 1. Vision

Lynx is a statically typed, compiled programming language designed to combine:

- Native-code performance, with value structs and unboxed generics for hot paths.
- Java-inspired readability, object-oriented programming, and type-first declarations.
- Modern conveniences: null safety, type inference, closures, `async`/`await`, and JavaScript-inspired imports.
- A small compiler, with most general-purpose functionality implemented in the Lynx standard library.

Memory is garbage-collected for objects and stored inline for structs (Specification §9). That makes Lynx closer to C#, Go, or Swift than to C or Rust: struct-heavy code can approach C performance, while object-heavy code pays for allocation and collection like any managed language. Performance is a design target, not a guarantee.

## 2. Ecosystem components

### 2.1 Lynx compiler (`lynxc`)

The compiler translates Lynx source code into native machine code. Its responsibilities stay focused on the language:

- Lexing and parsing.
- Abstract syntax tree construction.
- Name and module resolution.
- Type checking, null checking, and definite-assignment analysis.
- Generic instantiation (monomorphization) and overload resolution.
- Lowering of closures, `async` functions, exceptions, and `switch` into simpler constructs.
- Intermediate representation generation and optimization.
- Code generation through a backend (§4).
- Diagnostics, debug information, and compiler metadata.
- Integration with the linker and the Lynx runtime ABI.

The compiler does not implement library features. Networking, filesystem APIs, collections, JSON, and most other reusable functionality belong in the standard library or external packages.

The compiler is written in Rust until Lynx can compile itself; see [CODE.md](CODE.md).

### 2.2 Den

Den is Lynx's package manager and build orchestrator. Its responsibilities include:

- Creating and inspecting projects.
- Resolving, downloading, and updating dependencies.
- Maintaining `lynx.lock`.
- Managing the `.lynx` storage directory.
- Running build tasks.
- Invoking the compiler with resolved build information.
- Running applications and tests (`@Test` functions, Specification §22).
- Cleaning generated artifacts.
- Publishing packages, once a registry exists.

Commands:

| Command | What it does |
|---|---|
| `den new <name> [--library]` | Creates a project: `lynx.yaml`, `src/main.lynx`, and `.gitignore` |
| `den build [--release]` | Resolves dependencies, then compiles, unless nothing changed (§9) |
| `den run [--release] [-- arguments]` | Builds, then runs the program with the arguments; Den exits with the program's exit code |
| `den test [NAME] [--release]` | Builds and runs the project's `@Test` functions and methods, in the modules of the program and in files named `*_test.lynx`; exits with 1 when one fails. `NAME` runs one test, or those whose names contain it; `--list` prints them as JSON |
| `den clean` | Deletes the build output and the project's cached build data |
| `den add <name>[@version]`, `--path <dir>`, `--git <url> --tag/--commit` | Adds a dependency to `lynx.yaml` (the latest registry version when none is given) |
| `den remove <name>` | Removes a dependency |
| `den update [name]` | Moves registry dependencies to their latest versions |
| `den publish` | Publishes a library to the registry ([Registry.md](Registry.md)) |
| `den metadata` | Prints the entry module and where each package is, as JSON, for editors; fetches dependencies, builds nothing |
| `den doc [--private]` | Writes HTML documentation of the project into `build/doc` (`lynxc doc`) |

Den finds the project by searching upward from the current directory for `lynx.yaml`. `add`, `remove`, and `update` edit `lynx.yaml` in place, keeping its comments and layout, and put it back when the new dependencies do not resolve. Den exits with `0` on success, `1` for errors (compile errors included), and `2` when `lynxc` fails internally.

Den looks for `lynxc` next to its own executable first, then on `PATH`, and requires the same major and minor version as its own.

Both programs color their messages on a terminal: progress verbs, errors, diagnostics, and `den test` results. `--color auto|always|never` chooses; `auto`, the default, colors only a terminal, never when `NO_COLOR` is set, and also redirected output when `CLICOLOR_FORCE` is set. Den passes its choice for standard error on to `lynxc` with `--color`.

Dependencies come from the registry, from local directories (`Path`), or from git repositories at a tag or commit (`Git` with `Tag` or `Commit`). Registry versions are chosen by minimal version selection: each package gets the highest of the minimum versions anything in the graph asks for, never a newer release nobody asked for. A directory or git dependency of the project replaces registry requirements on the same name. A dependency must be a library (`Output: Type: Library`), and its `Source.Entry` is the module that `import ... from "name"` loads.

`lynx.lock` records each package's version, source, git commit, and a SHA-256 hash of its files (directory dependencies have no hash, since they change while you work on them). While the lock still satisfies `lynx.yaml`, builds use exactly the locked packages and check their hashes; when `lynx.yaml` asks for something the lock does not have, Den resolves again and rewrites the lock. The same packages always give a byte-identical lock file.

Den is written in Go. Its work is networking, file handling, archives, hashing, and running processes, which Go's standard library covers well, and Go produces a single static binary per platform with simple cross-compilation.

Den and `lynxc` are separate programs that talk through files and process exit codes, never through shared libraries:

1. Den resolves the project and writes a build plan, `build-plan.json`, into the storage directory (`metadata/<project>/build-plan.json`, §7): entry point, package locations, optimization level, and output path, all as absolute paths ([schema](../schemas/build-plan.schema.json)).
2. Den runs `lynxc build --plan <path> --message-format json`.
3. `lynxc` writes diagnostics to standard output as one JSON object per line, and exits with `0` on success, `1` for compile errors, or `2` for internal errors.
4. Den prints the diagnostics and reports the output artifact.

For `den test`, Den runs `lynxc list-tests --plan <path>`, which prints the program's `@Test` functions and methods as one JSON object: `{"version":1,"tests":[{"name":"addsNumbers","owner":null,"file":"main.lynx","line":5}]}`. `owner` is the class of a test method, and `file` is relative to the entry file's directory. Diagnostics go to standard error, and the exit codes are as above. It then runs `lynxc build --plan <path> --test`, which builds a program whose `main` runs every listed test with `TestRunner` from `lynx:testing`, and runs that program. Tests need not be exported: the generated runner module may import any declaration of the project's modules, which no other module can.

The build-plan format and the diagnostic format are versioned, with JSON Schema files kept in the compiler repository. Because the contract is plain JSON, `lynxc` can also be run directly, without Den, for single-file programs: `lynxc run hello.lynx`.

### 2.3 Standard library

The standard library is written in Lynx, on top of a small set of compiler intrinsics and runtime functions. Modules use the reserved `lynx:` prefix:

| Module | Contents |
|---|---|
| `lynx:core` | Built-in type methods, `Object`, exceptions, `Task<T>`, core interfaces. Its main names form the prelude (Specification §5.3). |
| `lynx:collections` | `List<T>`, `Map<K, V>`, `Set<T>`, and friends |
| `lynx:strings` | String building, formatting, parsing |
| `lynx:math` | `Math`, numeric helpers |
| `lynx:bytes` | Binary data: `ByteBuffer`, and text as UTF-8 bytes |
| `lynx:filesystem` | Files, directories, paths, `IOException` |
| `lynx:networking` | Sockets and addresses |
| `lynx:http` | HTTP client and server |
| `lynx:json` | JSON parsing and serialization |
| `lynx:threading` | Threads and synchronization |
| `lynx:async` | Executor control and `Task` combinators |
| `lynx:system` | The environment the program runs in: environment variables |
| `lynx:process` | Running other programs |
| `lynx:testing` | `@Test` and assertions, used by `den test` |
| `lynx:compiler` | Annotation processors: only while a program compiles |

The modules live in `stdlib/` as Lynx source (StandardLibrary.md). `lynx:core` is built into `lynxc`; the others are found in `lib/stdlib` of the toolchain (Specification §19.2). Two things are open only to these modules:

- **Runtime functions:** they declare `native` functions named `lynx_*`, implemented in C by the runtime ("Platform layer" in `lynx_runtime.c`: files through the wide-character C library on Windows and POSIX elsewhere, number parsing and formatting, and math) and in Rust by the interpreter (`crates/lynx_ir/src/natives.rs`). They never throw: they return a placeholder and set a status, which `lynx_status()` reads and the Lynx wrapper turns into an exception with a message built in Lynx, so messages are the same on every platform and backend.
- **Library intrinsics:** `uncheckedValue(value)` turns a `T?` into a `T` without a null check. Only the library may write `new T[n]` for a type parameter, whose elements must be set before they are read: `List` and `Map` keep plain elements this way. Elements without pointers may start as anything, so a reused large array is not zeroed again (`unset` in the IR); `LYNX_GC_STRESS` fills them with 0xA5 to show up a read of one. `copyArray(from, fromIndex, to, toIndex, count)` moves elements with one `memmove` and one write barrier, and `clearElement(array, index)` zeroes an element so that the array no longer keeps what it refers to.

Library APIs are designed for predictable costs: no hidden allocations, no hidden copies of large structs, and no accidental dynamic dispatch in performance-sensitive APIs. Generic APIs over structs use constrained type parameters instead of interface parameters, which would box (Specification §12.2).

### 2.4 Developer tools

- **`lynxc fmt [--check] [paths]`** formats files in the house style (braces on their own lines, four-space indentation, lines of at most 100 columns where they can be broken). It keeps comments, up to one blank line in a row, literals as written, parentheses, and the line breaks written in method chains, long expressions, argument lists, and struct literals. A line that is too long breaks its method chain before each call, its operator chain before an operator when what follows does not fit, or its argument list into one argument per line, in that order from the outside in. CI checks that the repository's own Lynx code is formatted. Before it writes a file, it parses the result again: the program and the comments must be the same, or the file is left alone. `lynxc fmt -` formats standard input to standard output.
- **`lynxc doc [--private] [--output DIR]`** (or **`lynxc doc --stdlib`**, for the standard library's reference) writes HTML documentation of a program's own modules (not its packages or the standard library) from their LynxDoc comments (Specification §3.2): an index of the modules, a page per module with its exported declarations and their public members, and one stylesheet, light or dark as the system prefers, with no script. Signatures and examples are highlighted and link to the declarations they name. `--private` documents everything. Documentation warnings (E0151) are printed; HTML written in a comment is shown as text.
- **`lynxc --explain E0103`** prints the long explanation of an error code, with an example that causes it and a corrected one. Every code has one (`crates/lynx_diagnostics/explanations/`), and the language tests compile the examples.
- **`lynxc reference FILE`** (or `lynxc reference lynx:collections`) prints a module's Referenceable Lynx (Specification §19.7).
- **`lynx-lsp`** is the language server. It runs the compiler's front end on the open file, with other open files as they are in the editor and the rest read from disk, and again on the open files that import what changed.
  - *Reading:* diagnostics as you type, which link to their page in the documentation; hover types and documentation; go to definition, type definition, and implementation; document links on imports; references and highlights; call and type hierarchies; the outline and workspace symbol search; folding, selection ranges, semantic highlighting; hints for the types of `var` and for the parameters of bare values; lenses that count uses and run programs and tests (for clients that ask, because they name the extension's commands).
  - *Writing:* completion of members, names in scope, struct fields, annotations, documentation tags, methods to override, imported names, and module paths; auto-import from the standard library, the project's packages, and its other files; signature help; rename; formatting of a file or a range.
  - *Fixing:* quick fixes that import a name, correct its spelling, handle null, add missing `case`s and methods, and add or remove `@Override`; refactorings that write out a `var`'s type, a constructor, or a documentation comment; organizing imports.
  - *Projects:* questions about a whole project (references, rename, implementations, hierarchies, lenses, symbols) are answered from a program made of all `.lynx` files in the Den project's directory, or, without one, of the files next to the open one. A method is renamed together with what it overrides and what overrides it; a name that a package or the standard library declares is not renamed. In a Den project, the server learns where the packages are from `den metadata`, and asks again when `lynx.yaml` or `lynx.lock` changes. It never runs Den in a downloaded package, where a new `lynx.lock` would break the package's hash.
  - *Referenceable Lynx:* definitions in downloaded packages and in the standard library open as `.r.lynx` files, which the server writes, read-only, into `cache/reference` in Den's storage. They are made of pieces of the source, so every position in them has one in the source: hover, definitions, and references work in them as in any file. Go to implementation opens the source itself. The `referenceFiles` option turns this off.
- **The VS Code extension** (`editors/vscode`) has a TextMate grammar for highlighting, the language configuration (comments, brackets, indentation), and starts `lynx-lsp` from the `PATH`, or from the `lynx.server.path` setting. It also runs and debugs programs: a `lynx` launch configuration (or F5, or the Debug button on a `.lynx` file) builds the program in debug mode with the LLVM backend, whose debug information maps machine code to Lynx lines and variables (§4), and starts CodeLLDB or Microsoft's C/C++ debugger on the executable. In a Den project, the build uses the packages from `den metadata`. A test (`crates/lynxc/tests/debugger.rs`) checks that `lldb` or `gdb` stops on a Lynx line and shows its variables. The extension also shows a project's tests in the Testing view (`den test --list`, `den test NAME`), has Den's commands as tasks with a problem matcher, and has commands that create a project and add a package.

## 3. Compilation pipeline

1. **Project discovery:** Den locates the project and reads its configuration.
2. **Storage initialization:** Den determines the active `.lynx` storage location.
3. **Dependency resolution:** Den resolves packages and verifies locked versions and checksums.
4. **Build configuration:** Den loads `lynx.yaml`, or compiles and runs `lynx.build.lynx` (§8).
5. **Build information:** The build produces `LynxBuildInformation`.
6. **Source discovery:** The compiler receives source roots, entry point, target, and options.
7. **Front end:** Lexing, parsing, name resolution, type checking, and null checking. When the program has annotation processors, rounds of processing come between parsing and checking: `lynxc` checks the declarations, runs the processors in the interpreter, and parses what they generate into the program ([AnnotationProcessors.md](AnnotationProcessors.md) §6).
8. **Lowering:** The checked AST becomes Lynx IR. Generics are instantiated; closures, `async` functions, and exceptions are lowered.
9. **Optimization:** Lynx-specific optimizations run on the whole program's IR (`crates/lynx_ir/src/opt.rs`), and `--dump-ir` shows what they proved:
   - **Devirtualization:** a virtual or interface call that only one method can answer, given every class in the program, becomes a direct call. This covers `final` methods and methods no subclass overrides.
   - **Null checks:** `!!` and `== null` on a local that only ever holds a new object or `this` are removed.
   - **Bounds checks:** `a[i]` right after the loop condition `i < a.length()`, with `i` counting up from 0 by 1, is marked `unchecked`, and the LLVM backend emits no check for it.
   - **Makers:** a call of a function that only creates an object, runs its constructor, and returns it (`iterator()` of most classes) is replaced by its body when nothing in it can throw, so stack traces stay the same. Calls on a local that only ever holds new objects of one class then become direct.
   - **Escape analysis:** a new object that is never stored, returned, thrown, or passed where it may be kept (an interprocedural summary of each function's parameters), and that no variable still holds when the loop that creates it goes around, is marked `new stack`. The LLVM backend places it in the function's frame, with zeroed room in front for the collector's header.
10. **Code generation:** The backend turns IR into object files (§4).
11. **Linking:** Application objects, standard-library objects, the runtime, and dependencies are linked.
12. **Output:** Den reports the resulting executable or library.

```text
Project
  |
  v
Den
  |-- configuration
  |-- storage and dependency resolution
  |-- build script (compiled and run by Den)
  |       |
  |       v
  |   LynxBuildInformation
  |
  v
lynxc
  |-- lexer / parser                       -> AST
  |-- annotation processors, in rounds     -> more AST
  |-- resolution / type and null checking  -> typed AST
  |-- lowering                             -> Lynx IR
  |-- Lynx IR optimizations
  |-- backend: C (bootstrap) or LLVM (release)
  |
  v
Linker + standard library + runtime
  |
  v
Native output
```

### 3.1 Modules in the compiler

The compiler is being ported to Lynx (Phase 24). `compiler/src/` holds the Lynx version: the lexer and parser, the program loader and type checker, lowering and the optimizer, the C backend, and a driver that builds with the host C compiler. Each stage must produce the same output as the Rust one (the hidden `lynxc dump-syntax`, `dump-check`, `dump-ir` and `dump-ir --c`) on every test program, and the language suite passes when built with it (docs/TASKS.md T24.2). `cargo xtask bootstrap` builds it with itself and requires each stage to produce the same IR and C as the one before (T24.3).

`lynxc` reads the entry file, then every module it imports, directly or not, and parses them all into one syntax tree with a list of the files. The type checker declares every module's types, functions, and variables in one program-wide numbering, but resolves names per module: each module has its own top-level names, exports, and import bindings, and sees `lynx:core`'s exports as the prelude. Lowering and the backends see one program. C symbols of modules other than the entry carry the module's number (`lxm2_helper__`), so private declarations with the same name do not collide.

Programs are compiled whole, from source, every time (docs/TASKS.md T14.7): with no separate compilation there is nothing to keep in sync, and generics are instantiated across modules for free. A 50-module program compiles in well under a second. Per-package metadata (exported declarations and their types, plus the generic code other packages instantiate) becomes necessary when either holds:

- Front-end time for dependencies dominates builds: in practice, when a project's dependencies reach the order of 100,000 lines, or a rebuild after a one-line change takes more than about two seconds.
- Packages are distributed without source, which needs metadata to type-check against and prebuilt objects to link.

Until then, Den passes package locations in the build plan, and `lynxc` reads the sources.

## 4. Compiler backend

The compiler keeps its own IR, and backends consume only that IR. The language specification does not depend on any backend.

Backends are introduced in stages:

| Stage | Backend | Why |
|---|---|---|
| 1. Bootstrap | Generate C source and compile it with Clang or GCC | Easiest to build and debug: the output is readable, and every platform has a C compiler. Exceptions use `setjmp`/`longjmp` at this stage. |
| 2. Release | LLVM, through the Rust `inkwell` bindings | Full optimization, debug information, zero-cost exception tables, and many targets. |
| 3. Optional | Cranelift | Much faster compilation than LLVM for debug builds, at lower code quality. |

Because both stages consume the same Lynx IR, the C backend stays useful as a portable fallback and as a reference for testing the LLVM backend: both must produce the same program output.

**The LLVM backend (Phase 18)** turns Lynx IR into LLVM IR text, which LLVM parses, verifies, optimizes, and compiles to an object file; the system C compiler links it with the runtime, as for the C backend. Text keeps the backend as simple as the C one and gives it all of LLVM IR, including Windows exception handling, which the `inkwell` builder API does not cover. Release builds use it by default. Details:

- **Locals** live in stack slots that LLVM's `mem2reg` turns into registers. Checked arithmetic uses LLVM's overflow intrinsics; floating-point to integer conversion uses the saturating intrinsics, which match the runtime's rules.
- **Calling conventions:** Lynx functions call each other with LLVM's own convention. Calls into the runtime and `native` functions follow the platform's C convention, of which only `lynx_str`, a 16-byte struct, needs care: Windows x64 passes it by reference and returns it through a hidden pointer, System V x86-64 splits it into two registers, AArch64 passes it as `[2 x i64]`.
- **Exceptions** are zero-cost: a call inside a `try` region is an `invoke` whose unwind edge leads to the handler. On Windows a throw is an SEH exception with Lynx's code, caught with `catchswitch`/`catchpad` and the runtime's filter; elsewhere it goes through the Itanium unwinder with the runtime's personality function. The runtime is compiled with `LYNX_UNWIND` for this.
- **Aliasing:** loads and stores of fields, array elements, and array lengths carry `!tbaa` metadata, so LLVM knows that storing an element changes no field and can keep a list's length in a register.
- **Slow paths:** a function that only throws, or that copies an array, is not inlined, so that the small functions calling it are.
- **Debug information:** debug builds carry a line table, one subprogram per function, and descriptions of named locals: DWARF, or CodeView on Windows.
- **Targets:** x64 and ARM64 on Windows (MSVC), Linux, and macOS (`lynxc build --target`).

### 4.1 Object model

- **References:** in the IR, every reference (a class object, an interface value, a boxed struct) has one opaque type, like LLVM's `ptr`. Instructions that need a layout name the class.
- **Objects:** an object is a header followed by its fields, with its superclasses' fields first. A subclass object therefore starts with the layout of its superclass, and upcasts cost nothing. The header holds a pointer to the class's runtime type record and the object's identity hash, which it gets when the hash is first asked for.
- **Class records:** each class has one, holding its name, its superclass's record, its vtable, its interface tables, and its size.
- **Virtual calls:** a class's vtable copies its superclass's slots, replaces the ones it overrides, and appends its new virtual methods, so a slot number means the same method in every subclass. Virtual calls index the receiver's vtable. Calls to `final` methods and `super.method()` are direct calls.
- **Interface calls:** every interface numbers its own instance methods (abstract and `default`). Each class has one table per interface it implements, directly or through superclasses and other interfaces. The checker builds the tables and reports missing implementations and conflicting defaults. A call through an interface finds the receiver class's table for that interface by the interface's number, a short linear search, then calls the slot. Interface methods called on a class value go through the same tables when the class does not define the method itself.
- **Boxing:** converting a struct to an interface allocates a box object of a generated class. The class has one field holding the struct's value, a `toString()` that shows the struct's own text, and interface tables whose methods unbox the value and call the struct's method. `default` methods run on the box itself.
- **Exceptions:** the IR marks protected regions with `TryEnter`/`TryExit` and ends blocks with `Throw`. The lowering copies `finally` blocks and resource closing onto every path out of a `try`: normal completion, each `catch`, rethrows, `return`, `break`, and `continue`. In C, each region is a handler on a runtime stack set with `setjmp`, and a throw `longjmp`s to the innermost one. Functions with a `try` make all their locals `volatile`, so changes made in the region survive the jump. The LLVM backend uses zero-cost exception tables instead (above). Runtime errors (overflow, bad indexes, ...) call `__raise` in lynx:core, which throws the matching exception; the entry point catches what reaches it and calls `__reportUncaught`. The interpreter keeps the handlers per call instead.
- **Async functions** (Specification §21) are lowered like other functions, with `await` as a temporary instruction; then a pass (`crates/lynx_ir/src/asyncs.rs`) turns each into a starter and a state machine. The starter makes a frame object (the task, the state, and a field per local), runs the state machine until it first suspends, and returns the task. The state machine is the `resume()` method of the frame's class, which implements lynx:core's `__Resumable`: its first block dispatches on the state, and the body runs inside a `try` region whose handler fails the task. At an `await` of an unfinished task it saves the locals still live (a liveness analysis that follows exception edges too), asks the task to resume it, leaves its `try` regions, and returns; resuming loads them back and enters the same regions again. The event loop itself is Lynx code in lynx:core: a ready queue, a timer heap, and the socket operations waiting for `lynx_net_poll`, one loop per thread.
- **Threads:** the runtime keeps each thread's exception handlers, current exception, stack trace, platform-call status, event loop, and socket poller in a per-thread state allocated as uncollectable memory, which the collector scans. The collector is built with `GC_THREADS`, and threads that lynx:threading starts register with it. Generated code defines `lynx_run_thread`, which runs lynx:threading's `__runThread` on the new thread. The interpreter has one thread: `Thread.start` runs the action to the end at once, so tests whose output does not depend on timing agree across backends.
- **Sockets:** operations start, then finish: `lynx_net_poll` waits for the next one on the running thread, through an I/O completion port on Windows (`AcceptEx`, `ConnectEx`, `WSARecv`, `WSASend`) and through kqueue (macOS) or epoll (Linux), which report a socket ready so the runtime can try the operation again. Data to send is copied out of the collected heap while the operation is pending.
- **Stack traces:** in debug builds every function records its name on a runtime stack as it runs, and exceptions copy that stack when they are created. Unlike a native unwinder (DbgHelp, `backtrace`), this works the same with every C compiler and in the interpreter, so tests can check traces; it costs a push and a pop per call, so release builds leave it out.
- **Closures:** the type checker turns each lambda and anonymous class into a class: a lambda's has one method, implementing its functional interface. Their bodies are checked where they are written, so the enclosing variables they use are recorded as captures. The class's objects hold the captures in fields after their own, filled in when the object is created, and the method reads them back on entry. A captured variable that anything assigns after its declaration lives in a heap cell, an object with one field that the function and its closures share; a variable that is never reassigned is copied instead. A new cell is made each time the declaration runs, so each loop iteration gets its own.
- **Generics:** the type checker checks generic code once, with type parameters as their own kind of type, and records the type arguments of every generic call and `new`. The lowering copies generic functions, classes, and structs for each set of concrete type arguments the first time it needs one, applying the type arguments to every type in the copied code: `Box<integer>` gets its own class with an `i32` field and its own methods. A call on a value of a type parameter becomes, in each copy, what the type argument has: a virtual or interface call for objects, a direct call of the struct's method, or `compareTo` of a primitive. Interfaces stay one per declaration, since a class implements a generic interface only once. Lambdas and anonymous classes inside generic code are generic over the type parameters around them. Copies whose type arguments nest more than 24 deep are reported as unbounded.
- **Pruning:** after lowering, functions and classes that cannot be reached from `main` and module initialization are removed. A class in use keeps every method in its tables, because a virtual call could reach any of them.

## 5. Compiler, runtime, and standard-library boundary

The compiler defines a small, documented set of intrinsics and runtime functions. Illustrative examples:

```java
// Illustrative runtime functions used by lynx:core; not ordinary library APIs.
native isize lynx_write(integer fd, usize address, usize length);
native long lynx_timestamp_nanos();
```

Allocation, write barriers, and stack walking are emitted directly by the compiler rather than declared as `native` functions.

| Layer | Owns |
|---|---|
| Language/compiler | Syntax, type system, semantic rules, lowering, intrinsics |
| Runtime | Startup, garbage collector, exception unwinding, stack traces, async executor core, minimal platform I/O |
| Standard library | Strings, collections, filesystem, networking, HTTP, JSON, higher-level concurrency |
| External packages | Reusable functionality outside the standard library |

The runtime is a small C library (later possibly Lynx) linked into every program, together with its garbage collector (§6): its own (`runtime/src/lynx_gc.c`) in LLVM builds, the Boehm collector (`runtime/bdwgc`) in C backend builds. Both are embedded in `lynxc` as source. The first build with a given C compiler compiles them (a few seconds) into a per-user cache: `LYNX_CACHE_DIR` if set, otherwise `%LOCALAPPDATA%\lynx`, `~/Library/Caches/lynx`, or `$XDG_CACHE_HOME/lynx` (`~/.cache/lynx`). Later builds only link the cached objects. Compiling with the program's own compiler avoids mixing C runtimes and object formats, for example MSVC libraries with MinGW GCC. The cache key covers the runtime's sources and the compiler, so a new `lynxc` or compiler gets a fresh build. Installers could ship prebuilt objects for the default compiler in the same layout; they do not yet. Its startup sequence:

1. Initialize the garbage collector and the executor.
2. Run module initializers in dependency order (Specification §19.6).
3. Call `main`, waiting for its task if it is `async`.
4. Report uncaught exceptions to standard error and set the exit code (Specification §5.2).

## 6. Memory management

The language requires a tracing garbage collector (Specification §9). Each backend has its own:

| Backend | Collector | Compiler support needed |
|---|---|---|
| C | Boehm–Demers–Weiser conservative collector (`runtime/bdwgc`) | None: allocations call `GC_malloc`, and the collector scans stacks and heap conservatively. |
| LLVM | The runtime's own: precise heap, generational, non-moving (`runtime/src/lynx_gc.c`) | Pointer layouts for classes and arrays, write barriers, and the program's globals as roots. |

The LLVM backend's collector (T23.3):

- **Heap:** small objects live in 64 KiB blocks of equal cells, one size class per block, up to 32 KiB; larger ones get a region each. Up to 16 MiB of freed regions are kept for reuse, so a growing array does not ask the system for the same sizes again and again. Every object has an 8-byte header in front of it. A page map finds the block of any address, so a pointer into an object, such as a substring into its text, keeps the object alive. Nothing moves.
- **Precise heap:** the backend emits, for each class and each array type, the offsets of the pointers in it (`lynx_layout`): object and array references, and strings' text. The runtime's own allocations are scanned conservatively.
- **Allocation:** each thread has a list of free cells for each size class, `lynx_gc_cells`. Release builds allocate an object of up to 248 bytes without a call: they take the first cell of its list, zero it, and store its class and header. They call the runtime when the list is empty. A thread allocates from blocks only it uses. (Programs linked by MinGW's GCC always call the runtime: GCC emulates thread-local variables there.)
- **Generations:** marks are sticky. An object that survives a collection stays marked and is old. A minor collection marks from the roots, the remembered set, and the old runtime objects. A mark is the number of the last full collection, so a full collection clears every mark by counting up.
- **Background cycles:** once the live bytes pass twice what the last cycle left (at least 32 MiB), background threads mark the old objects while the program runs. New objects are not their business: minor collections go on meanwhile, and what survives one counts as marked. The program may store pointers into old objects at the same time, and no extra barrier is needed for that: the first store into an old object remembers it, each pause scans the remembered objects again, and it marks what they and the roots point to for the cycle. When nothing is left to mark, a last short pause does the same and ends the cycle; if it finds much, the background goes on. The background then sweeps the blocks. When the program makes old objects faster than they are marked, the thread that allocates marks some itself.
- **Marking on several threads:** objects to scan travel in 4 KiB packets, and a thread that has none left takes one, or half of another thread's. Long arrays are scanned in slices. A pause that takes more than 3 ms gets help from up to three threads (`LYNX_GC_THREADS` sets how many mark in all). The threads start when a program first needs them, so small programs have none.
- **Pauses:** with more than 64 MiB live, minor collections come more or less often to stay near 1.5 ms, and one also starts when 32,768 or more old objects are remembered. Smaller heaps allow 20 ms, because collecting more often costs them more than it gains.
- **Sweeping:** a pause does not free cells. The thread that next allocates from a block sweeps it first, so the pause does not depend on how much is dead. Blocks that are empty, and that nothing used since the last cycle, go back to the system.
- **Cheap full collections:** while less than 1 MiB needs tracing, every collection is full and in one pause, and one also starts after 2 MiB of large objects. Freed large regions are kept until eight full collections in a row found no use for them. It costs as little as a minor one, and it frees the old lists that died together with their arrays, which a minor collection keeps.
- **Memory from the system:** blocks come from 2 MiB arenas. On Linux, arenas after the first two ask for huge pages, which saves most page faults.
- **Marking** fetches the headers of the next 16 objects into the cache while it marks others. A minor collection starts after 2 to 32 MiB of allocation, or up to a quarter of the live bytes: more while pauses are short and many of the new bytes survive, less when they are long or few do.
- **Write barrier:** before a pointer is stored into an object's field or an array element, compiled code reads a byte of the object's header. If the object is old and not yet remembered, it calls `lynx_gc_store` first, which looks at the pointer: an old object that a running cycle has already marked, or memory outside the heap, needs nothing. Otherwise it adds the object to a buffer of the thread's own (`lynx_gc_remember`), and takes the heap lock only when that is full. The pointer is always loaded before that byte is read: a collection that comes in between finds it in a register, and does not find one that is loaded later. Objects on the stack have a mark in their header from which LLVM sees that they need no barrier. The runtime itself stores pointers only into memory it has just allocated, or into its own conservative objects, which every minor collection scans.
- **Roots:** each thread's stack and registers, and its runtime state, scanned conservatively; the program's globals, registered at startup; the runtime's list of starting threads.
- **Exit:** on Windows and macOS, a program that ends takes the heap lock and keeps it. Ending a process ends its other threads first, and one that had just stopped the exiting thread could never let it run again.
- **Stopping threads:** the collecting thread holds the heap lock and stops the others wherever they are. Windows uses `SuspendThread` and `GetThreadContext`, and macOS the kernel's `thread_suspend` and `thread_get_state`; Linux uses a signal whose handler waits. (On macOS, `pthread_kill` takes a lock that a stopped thread may hold.) Compiled code needs no safepoint polls. Each thread allocates from blocks only it uses, without a lock, and those blocks are not swept while it does, so a thread stopped halfway through an allocation is safe. While threads are stopped, the collector takes memory only from the operating system, since a stopped thread may hold `malloc`'s lock.
- **Checks:** `LYNX_GC_STRESS=N` collects every N allocations. `LYNX_GC_VERIFY=1` repeats each pause's marking as a full trace and stops the program if it finds a live object left unmarked: a pointer stored without the barrier, or an object that a background cycle missed. `LYNX_GC_CONCURRENT=0` turns background cycles off, so that full collections stop the program, to compare. `LYNX_GC_STATS=1` prints the number of collections, the pause times, and the heap size at exit. `LYNX_GC_PROFILE=1` prints the time spent allocating (fast allocations are counted, at a cost measured when the program starts), marking, and sweeping, for `cargo xtask bench --profile`. The language tests run every program a fourth time, as `@llvm-gc`, with `LYNX_GC_STRESS=100` and `LYNX_GC_VERIFY=1`.

Stacks are scanned conservatively instead of through LLVM stack maps, so the collector cannot move objects. Stack maps would allow compaction later; the language never exposes object addresses, so that would not change Lynx semantics.

Independent of the collector:

- Structs, primitives, and enums never allocate unless boxed to an interface type.
- Escape analysis places objects that never escape on the stack (LLVM builds, §3).
- `Closeable` with try-with-resources gives deterministic cleanup of non-memory resources.

## 7. Storage model

Lynx uses a directory named `.lynx` for caches, downloaded dependencies, compiled dependency artifacts, temporary files, metadata, and toolchain data.

### Global mode

The default location is the user's home directory:

- Windows: `%USERPROFILE%\.lynx\`
- Linux/macOS: `$HOME/.lynx/`

The layout:

```text
.lynx/
├── cache/
│   └── artifacts/<project>/     build cache keys (§9)
├── packages/
│   ├── registry/<name>@<version>/   unpacked registry packages
│   └── git/<url-hash>-<rev>/        git checkouts, without .git
├── toolchains/
├── metadata/<project>/          build-plan.json
└── tmp/<project>/               test runner executables
```

`<project>` is the project directory's name followed by a hash of its full path, so projects with the same name do not collide.

Global storage lets projects share downloaded packages and reusable cache entries.

### Project mode

The directory is placed inside the project:

```text
MyApplication/
├── .lynx/
│   ├── cache/
│   ├── dependencies/
│   ├── artifacts/
│   └── metadata/
├── src/
├── lynx.yaml
└── lynx.lock
```

Project storage is useful for isolated builds and CI environments. It uses the same layout as global storage.

### Configuration

```yaml
Storage:
  Mode: Global
  Directory: null
```

Or:

```yaml
Storage:
  Mode: Project
  Directory: .lynx
```

Precedence, from highest to lowest: the `LYNX_HOME` environment variable, then project configuration, then the default global location.

**Bootstrap requirement:** Den must determine the storage location before downloading dependencies or running the build script. A build script may change storage for later build operations, but it cannot change where its own dependencies were bootstrapped from.

## 8. Build system

A project is configured by one of:

- `lynx.yaml`: declarative configuration with PascalCase keys.
- `lynx.build.lynx`: Lynx code for custom build logic.

If both exist, `lynx.build.lynx` takes precedence.

### 8.1 Build API

The build file exposes one function:

```java
LynxBuildInformation build(LynxBuildContext ctx)
{
    ctx.project()
        .setName("ExampleApplication")
        .setVersion("1.0.0");

    ctx.addTask("generate", task ->
    {
        println("Generating sources...");
    });

    ctx.addTask("prepare", new BuildTask()
    {
        @Override
        public void run(BuildTaskContext task)
        {
            println("Preparing the project...");
        }
    }).dependsOn("generate");

    return ctx.createInformation();
}
```

- `LynxBuildContext` is the mutable API for configuring the build.
- `LynxBuildInformation` is the frozen result consumed by Den and the compiler.
- `BuildTask` is a functional interface, `void run(BuildTaskContext task)`, so a task is a lambda or an anonymous class.
- `addTask(name, task)` registers a named task and returns a handle for declaring ordering with `dependsOn`.

### 8.2 Running the build file

Den compiles `lynx.build.lynx` with `lynxc build --build-script` into a small executable, caches it in `.lynx`, and runs it. This keeps Den simple: it never embeds the compiler or an interpreter.

- **The program.** `lynxc` generates its `main`, which calls the build file's `build` with a new `LynxBuildContext`. With no arguments, the program prints the returned `LynxBuildInformation` as one line of JSON (version 1), after anything `build` printed; Den shows the earlier lines and reads the last. With `run <task>`, it runs that task alone and exits with 1 if the task throws.
- **Caching.** `--dep-file` makes `lynxc` list the build file and every module it imports. Den keys the cached program on their contents, the compiler's version, and `LYNX_CC`, `LYNX_STDLIB`, and `CC`, and builds it again when one changes.
- **Configuration.** The JSON becomes the same configuration as `lynx.yaml`, with the same validation and defaults. Settings the build API has no methods for (`Storage`, `Build`, `Source.Directories`) keep their defaults, so a build file's project uses global storage.
- **Tasks.** Den runs each task as `<program> run <task>`, in the project directory, after the tasks it depends on, in the build file's order otherwise. A duplicate name, a dependency on a task that is not registered, or a cycle is an error before any task runs; a failing task stops the build. Tasks run before every `den build`, `run`, and `test`, before Den decides whether the project is up to date.
- **Limits.** A build file cannot import packages yet, and a project configured by one cannot be published or edited with `den add`, `remove`, or `update`; dependencies whose directory has only a build file are not supported.

### 8.3 Lifecycle

1. Read enough configuration to identify the project and bootstrap storage.
2. Resolve dependencies needed by the build file, if any.
3. Compile and run `lynx.build.lynx` if present.
4. Validate the returned `LynxBuildInformation`.
5. Run registered tasks in dependency order. A failing task stops the build.
6. Pass the final configuration to the compiler.
7. Store reusable artifacts and metadata in `.lynx`.

Build scripts run arbitrary code, so they need a trust model. The first time a project's build file runs, Den says that it runs a program that can do anything the user can; restricted permissions or sandboxing should follow.

**Open:** task inputs and outputs for incremental builds, cancellation, logging, and asynchronous tasks.

### 8.4 `project.lynxb`

Den evaluates the settings of a `project.lynxb` itself (Specification §24.3), without the compiler. Only its tasks are compiled:

- **The module.** Den writes one Lynx module with the file's imports, its `let` names, a function for each `run` block, and a `main` that calls the one it is asked for. Everything stands on the line it has in the build file, so `lynxc build project.lynxb --source <module>` reports errors at the right line; Den corrects the column where a line starts differently.
- **Values.** The program reads the `let` values from environment variables that Den sets when it runs a task. So a changed value needs no new program, and a value from `env`, which can be a secret, is in no file.
- **Caching.** The program is built again when its module, a module it imports, or the compiler changes, not when a setting does. A task with `inputs` or `outputs` is skipped while its program, the values, and the contents of its inputs are the same, and its outputs exist.

- **Editors.** Den has the only parser of these files, so editors ask it: `den editor <file>` reads a text from standard input, saved or not, and prints JSON (version 1) with its problems and tasks. With `--complete OFFSET` it lists what can be written there, with `--format` it formats the text, and with `--code` it has `lynxc check --source` check the tasks' code too.

## 9. Caching and reproducibility

Cache keys account for every input that affects output:

- Compiler version.
- Target triple and target features.
- Optimization and debug settings.
- Source content and the imported module graph.
- Dependency identities and versions.
- Relevant build-script outputs.
- Standard-library version.
- Relevant environment inputs.

Den's build cache (Phase 17) keys each build by: the `lynxc` version (which fixes the standard library), target, mode, output path, a hash of every project file, each dependency's name, version, source, and file hash, and the `CC`, `LYNX_CC`, and `LYNX_STDLIB` environment variables. When the key and the executable are unchanged, `den build` prints "up to date" and does nothing. `Build: Clean: true` in `lynx.yaml` ignores the cache.

`lynx.lock` records resolved dependency versions and integrity hashes. It belongs in source control.

## 10. Distribution and installers

A Lynx release is one toolchain directory per platform, packaged with each platform's native installer technology:

```text
lynx-<version>-<target>/
├── bin/
│   ├── lynxc(.exe)
│   ├── den(.exe)
│   ├── lynx-lsp(.exe)  # the language server, for editors
│   ├── lynxup(.exe)    # updates the toolchain it is part of
│   └── *.dll           # Windows: the Visual C++ runtime that lynxc needs
├── lib/
│   └── stdlib/         # standard-library sources
├── share/
│   └── doc/lynx/       # README and licenses
└── install.sh          # Linux and macOS archives: installs to a prefix
```

`cargo xtask dist` builds and stages this directory for the machine it runs on, checks that every file is there and that `lynxc`, `den`, `lynx-lsp`, and `lynxup` report the workspace's version with `--version`, and archives it. The runtime and the garbage collector are embedded in `lynxc` as source and compiled into a per-user cache on first use (§5), so there is no `lib/runtime`.

| Platform | Installer | Built with | Installs to | Puts tools on PATH by |
|---|---|---|---|---|
| Windows (x64, ARM64) | `.exe` setup wizard | NSIS (`makensis`) | `%ProgramFiles%\Lynx` (all users) or `%LOCALAPPDATA%\Programs\Lynx` (current user) | Adding `bin` to the system or user `Path` |
| macOS (Apple silicon, Intel) | `.pkg` | `pkgbuild` and `productbuild` | `/usr/local/lynx` | A file in `/etc/paths.d` |
| Linux (x64, ARM64) | `.deb`, `.rpm`, Arch package | nFPM | `/usr/lib/lynx` | Symbolic links in `/usr/bin` |
| Any | `.tar.gz` / `.zip` archive | The release script | Anywhere | The user |

- Every installer registers an uninstaller: Windows "Apps & features", the package manager on Linux, and an uninstall script on macOS.
- Generated programs need a system linker and C runtime. Until Lynx ships its own linker, installers check for one and explain what to install: Build Tools for Visual Studio on Windows, Xcode Command Line Tools on macOS, and `gcc` or `clang` on Linux (declared as a package dependency).
- Releases are built by CI on each operating system, because macOS packages can only be built on macOS: `.github/workflows/release.yml`, on a `v*` tag. It smoke-tests every installer and package manager on clean runners before it publishes. Run by hand, it is a dry run.
- Windows binaries and installers are signed with Authenticode. macOS packages are signed and notarized. Both happen when the signing secrets are configured; `LYNX_SIGN_COMMAND` is the hook for `cargo xtask dist` and the Windows installer. Until then, Windows SmartScreen warns about the setup ("Windows protected your PC") when it comes from a download, `winget install` included, and the user must choose "Run anyway".
- Linux binaries are built on Ubuntu 22.04, so the packages need glibc 2.35 or newer. There is no Alpine `.apk` yet: Alpine needs a musl build of `lynxc` (its `gcompat` lacks glibc symbols that LLVM uses, such as `mallinfo2`).
- Package managers: `installers/packages/manifests.sh` writes a Homebrew formula, a Scoop manifest, and winget manifests for a release. The release workflow pushes the first two to a tap and a bucket, and submits the winget manifests, when their tokens are configured.
- `lynxup` (`den/cmd/lynxup`, `den/internal/lynxup`) updates the toolchain it is part of: `lynxup update [version]`, `lynxup check`, and `lynxup show`. It finds out how that toolchain was installed and installs the release's file of the same kind: the setup program silently, the `.pkg`, the `.deb`, `.rpm` or Arch package, the archive with `install.sh`, or an unpacked archive in place. It runs only a file whose hash is in the release's `SHA256SUMS`, over HTTPS. That guards against broken downloads, not against a release that was itself replaced, which takes signatures (T21.6). Homebrew and Scoop update what they installed, so `lynxup` names their command instead. Windows cannot delete a running program, so the old files are renamed (`*.lynxup-old`) and deleted by the next update; when an installation fails, they go back. `LYNXUP_RELEASES` names another address with the layout of a GitHub releases page.

## 11. Open architecture decisions

- Precise GC design: generations, moving or not, concurrent marking.
- ABI and FFI guarantees.
- Unwinding strategy details per platform.
- Async executor design: thread pool size, work stealing, I/O integration (epoll, kqueue, IOCP).
- Standard-library bootstrap: which parts are intrinsics, runtime C, or Lynx.
- Target support and linker strategy, including cross-compilation.
- Incremental compilation granularity (per module or per function).
- Package registry security model: signing, and a default public registry ([Registry.md](Registry.md) §6).
- Bundling a linker (LLD) and platform libraries so Lynx works without a system C toolchain.
- Build-script sandbox and permissions.
