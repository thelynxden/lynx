# Changelog

What changed for people who use Lynx. The [release pages](https://github.com/thelynxden/lynx/releases) have the files.

## Not released yet

- `den config` shows and changes Den's own settings on a computer: `color`, and `registry` for another package registry.

## 0.1.4 (30 December 2026)

- `project.lynxb` is new: one build file instead of `lynx.yaml` and `lynx.build.lynx`, with profiles, conditions, shared files, and tasks in Lynx ([how it looks](docs/BuildFiles.md)). `den new` creates it, and `den migrate` makes it from an older project's file.
- `den task <name>` runs a task of `project.lynxb`, and `den tasks` lists them.
- `den fmt` formats `project.lynxb` and the project's source code.
- The VS Code extension has colors, errors, suggestions, and formatting for `project.lynxb`, and runs its tasks.

## 0.1.3 (30 December 2026)

- Fixed: on macOS, a program with several threads could freeze when a garbage collection stopped them. Every earlier release has this problem.
- Fixed: on Windows, the C backend could not build a program that copies a struct with a nullable field in a function with `try`.
- Much shorter garbage collection pauses with large heaps: with 1 GiB of objects, the longest one went from about 390 to 6 ms on Windows. Most of the work now happens in the background while the program runs.
- Programs that allocate are faster, above all with several threads, and `List` and `Map` take less memory.
- `for` loops over a `List` are up to 2.5 times as fast: they no longer allocate an iterator. The same goes for many iterators you write yourself.
- Binary data: `lynx:bytes` has a `ByteBuffer` for numbers, text, and variable-length integers, and TCP connections and files read and write `ubyte[]`.
- `hashCode()` and `toString()` of plain objects number them in the order they are first asked for, not the order they were created.
- Fixed: typing a closing quote or a `/` in the editor opened a list of suggestions.

## 0.1.2 (27 December 2026)

- `lynxup` updates Lynx the way it was installed.
- Completion is new: it knows where the cursor is, offers namespaces, type parameters, and generated code, and puts what fits first.
- The docs have a page for every type, function, and method of the standard library, and the editor links to them.

## 0.1.1 (27 December 2026)

- Fixed: going to a definition in a downloaded package broke the project ("integrity check failed").
- Fixed: the language server could stop on characters such as `é`.
- Fixed: references and rename missed files that import the open one.
- Go to definition shows packages and the standard library as Referenceable Lynx (`.r.lynx`), and `lynxc reference` prints it.
- More editor features: implementations, call and type hierarchies, use counts, quick fixes, and automatic imports.
- `den test <name>` runs one test, and `den test --list` lists them.

## 0.1.0 (27 December 2026)

The first release: the compiler, Den, the language server, and the standard library.
