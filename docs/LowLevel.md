# Low-level code

The design for Phase 27 in [TASKS.md](TASKS.md): pointers, memory that a program allocates and frees itself, and calling C libraries. **Nothing of it is built yet.** The main questions were decided on 31 December 2026; [they are at the end](#decided), with the reasons.

## What it is for

1. **C libraries**, such as SQLite, zlib, or a window library. Today `native` functions are meant for numbers, `boolean`, and structs of them only (Specification §23). The compiler does not enforce that: it accepts a `string` too, and then hands C a pointer to Lynx's own string object, which is not text to C.
2. **Memory the garbage collector should not see:** large buffers, or layouts that a file or a device prescribes.
3. **Hot loops** where a bounds check costs too much. This is rare: arrays are already as fast as in C in our benchmarks.

Safe Lynx stays as it is. A program without `unsafe` cannot corrupt memory, whatever packages it uses that have none either.

## Turning it on

```
// project.lynxb
build.allowUnsafe = true
```

`unsafe` then says where:

```java
void main()
{
    integer total = 5;
    unsafe
    {
        integer* at = &total;
        *at += 1;
    }
    println(total);     // 6
}
```

- The setting says *that* a project has unsafe code, and `unsafe` says *where*. Without the setting, `unsafe` is an error that names it.
- `unsafe void f()` declares a function that only an `unsafe` block can call, because its caller has to keep a promise. Its body is not unsafe by itself: it needs a block too, so that each dangerous line is still marked.
- The setting covers a project's own code. A package has it in its own file, in the fixed part, so Den can read it without running anything.

## Pointers

| | |
|---|---|
| `T*` | Points to a `T`. Never null, like every type in Lynx |
| `T*?` | May be null, and has to be checked first |
| `void*` | Points to something of unknown type; only comparable and convertible |
| `&place` | The address of a local variable, a struct's field, or an element of memory or of a pinned array. Not of an object or its fields |
| `*p`, `p[i]`, `p.field` | Reads or writes what it points to |
| `p + n`, `p - n`, `p - q` | Counts in elements, as in C |
| `p as U*`, `p as usize` | Conversions, only in `unsafe` |

- `T` can be a number, `boolean`, `character`, a pointer, an enum without data, or a struct of these: types without references that the collector has to know about.
- A pointer itself is an ordinary value: it can be stored and passed anywhere. Only *using* it needs `unsafe`.
- Structs in such memory have the layout that C gives them on that platform.

**Reading `a * b;`:** a statement that starts with a type and `*` and then has a name and `=` or `;` declares a pointer. Today `a * b;` alone is accepted, and does nothing. It becomes an error that says so when `a` is a variable, so no program changes its meaning silently.

## Memory

```java
import * as Memory from "lynx:memory";

unsafe
{
    integer* block = Memory.allocate<integer>(16);
    Memory.free(block);
}
```

`allocate`, `allocateZeroed`, `reallocate`, `free`, `copy`, `move`, `set`, `compare`, `sizeOf<T>()`, `alignOf<T>()`, and `stackAllocate<T>(count)` for the time of a function call.

A pointer into an ordinary array needs `pin`. The array stays alive and in its place until the block ends, and the pointer cannot be used after it:

```java
ubyte[] data = new ubyte[4096];
unsafe
{
    pin (ubyte* start = data)
    {
        read(file, start, data.length());
    }
}
```

## C libraries

```java
native("sqlite3") integer sqlite3_open(string path, Database** result);
```

- The name in `native("...")` is the library. The build file says where it is, if the system does not know: `link.sqlite3 = "libs/sqlite3"`.
- A `string` argument arrives as text that ends with a zero byte, for the time of the call. An array argument arrives as a pointer to its first element, also for the time of the call. Neither needs `pin`.
- A Lynx function can be passed as a callback when it is a top-level function, not a lambda that keeps variables.

Calling a function with a pointer in its signature needs `unsafe`. One with only numbers, `boolean`, `string`, arrays, and structs of numbers does not.

## Mistakes

These are undefined behavior in a release build: using memory after `free` or outside of its block, a pointer to a local whose function has returned, a misaligned pointer, reading memory that was never written, and freeing twice.

Debug builds find the common ones, and name the line: a null or misaligned pointer, freeing twice or something that was not allocated, and blocks that were never freed when the program ends. Freed memory is filled with a pattern, so that using it goes wrong early.

## Packages with unsafe code

A package says in the fixed part of its build file that it has unsafe code, and the registry shows it. What Den does when a project gets such a package, directly or through another one, is a setting of the user:

```sh
den config unsafe-packages ask      # the default
den config unsafe-packages allow
```

- **`ask`:** Den names the package and asks before it goes on. The answer goes into `lynx.lock`, so the people who share the project, and CI, are not asked again. Where nobody can answer, such as in CI, a package that is not in the lock file yet is an error that says what to do.
- **`allow`:** Den says that the package has unsafe code, and goes on.
- A package that gets unsafe code in a later version counts as new.

It is one of Den's own settings (Specification §25), not one of the project: it is about how careful a person wants to be. A project cannot turn the question off for others.

## Decided

1. **Pointer types are written `integer*`,** as in C, C++, and C#. `Pointer<integer>` would have needed no new syntax for types, but `&` and `*` are needed anyway, and every C example would have to be translated.
2. **There is `pin`,** as C# has `fixed`. The collector never moves an object today, and the plan for one that does (T26.7) was dropped after measuring. `pin` costs a line, keeps the array alive for sure, and leaves the way open for a moving collector.
3. **Only C functions with pointers in their signature need `unsafe`.** Strictly, any C function can do anything, and Rust asks for `unsafe` every time. But functions of numbers alone are rarely where it goes wrong, and existing programs keep working.
4. **Whether Den asks about packages with unsafe code is the user's choice,** as above.

## Order of work

C libraries first, because that is what programs cannot do at all today: pointers (T27.3, T27.4), then `native` (T27.7), then `lynx:memory` (T27.5), and the checks (T27.8). Each step works on its own.
