# Lynx — Standard Library

**Status:** Draft 0.2 (Phases 16 and 19)  
**Language:** [Specification.md](Specification.md) · **Design:** [Architecture.md](Architecture.md) §2.3 · **Work plan:** [TASKS.md](TASKS.md)

The modules that ship with Lynx, written in Lynx in `stdlib/`. Their declarations are the reference; this page summarizes them. [docs.lynxlang.dev](https://docs.lynxlang.dev/std/core) has a page for each of them, made from those declarations and from the explanations and examples in [reference/](reference), which `cargo test -p lynxc --test reference` runs. Modules are imported with the `lynx:` prefix, except `lynx:core`, whose exports every module sees (Specification §5.3).

## `lynx:core`

- `Object`, `Exception` and the built-in exception types (Specification §20.2), `Comparable<T>`, `Closeable`.
- `print`, `println`.
- `Iterable<T>` (`iterator()`) and `Iterator<T>` (`hasNext()`, `next()`), which for-each loops use (Specification §16.2).
- Functional interfaces: `Action` (`run()`), `Function<T, R>` (`apply`), `Predicate<T>` (`test`), `Supplier<T>` (`get`), `Consumer<T>` (`accept`).
- The annotations of Specification §22.4.
- `Task<T>` (Specification §21.1): `new Task<T>()`, `complete`, `fail`, `isDone`, `isFailed`, `wait`. `async` functions return tasks, and each thread's event loop is part of lynx:core.

Methods every value has (Specification §4.5):

| Method | On | Result |
|---|---|---|
| `toString()` | every type | Its text |
| `hashCode()` | every type | An `integer` that equal values share: objects use `Object.hashCode`, strings and numbers hash their content, structs combine their fields (unless they declare `hashCode()`), `null` is 0 |
| `equals(other)` | every type | `Object.equals` for objects; `==` for everything else |
| `compareTo(other)` | numbers, `character`, `string` | -1, 0, or 1 |
| `chars()` | `string` | Its characters, as a `character[]` |
| `wrappingAdd`, `wrappingSub`, `wrappingMul` | integer types | The wrapped result, in every build |
| `checkedAdd`, `checkedSub`, `checkedMul` | integer types | The result, or `null` on overflow |
| `saturatingAdd`, `saturatingSub`, `saturatingMul` | integer types | The result, or the type's limit it went past |

## `lynx:collections`

| Type | Main operations |
|---|---|
| `List<T>` | `add`, `addAll`, `insert`, `get`, `set`, `removeAt`, `remove`, `indexOf`, `contains`, `size`, `isEmpty`, `clear`, `first`, `last`, `filter`, `map`, iteration |
| `Map<K, V>` | `put`, `get` (null when missing), `getOrDefault`, `containsKey`, `remove`, `keys`, `values`, `size`, `isEmpty`, `clear` |
| `Set<T>` | `add`, `contains`, `remove`, `size`, `isEmpty`, `clear`, iteration |
| `sort(list)` | Sorts a `List<T extends Comparable<T>>` in place; stable |

- `Map` and `Set` hash keys with `hashCode()` and compare them with `equals()`. They iterate in the order keys were first added; replacing a value keeps the key's place.
- Indexes out of range throw `IndexOutOfBoundsException`.
- `toString()` gives `[a, b]` for lists, `{key: value}` for maps, and `{a, b}` for sets.

## `lynx:strings`

- `StringBuilder`: `append(value)`, `appendLine(value)`, `length()`, `clear()`, `toString()`.
- `join(parts, separator)`, `split(text, separator)` (an empty separator splits after every character), `replace`, `repeat`, `padLeft`, `padRight`, `reverse`, `fromChars`.
- `format(template, values)`: each `{}` in the template takes the next string.
- `formatFixed(value, decimals)`: a `double` with exactly that many decimals, rounded.
- `parseInteger`, `parseLong`, `parseDouble`, which throw `FormatException`, and `tryParseInteger`, `tryParseDouble`, which return null. Integers are an optional sign and decimal digits; doubles are decimal numbers with an optional exponent (`-1.5e3`), without spaces, hexadecimal, or `NaN`.
- `isDigit`, `isLetter`, `isWhitespace` (ASCII until the Unicode tables arrive).

## `lynx:math`

`Math.PI`, `Math.E`, and the static methods `abs`, `min`, `max`, `clamp` (for `integer`, `long`, and `double` where it applies), `sqrt`, `pow`, `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`, `exp`, `log` (natural), `log10`, `floor`, `ceil`, `round` (halves away from zero), `isNaN`, and `isInfinite`.

## `lynx:filesystem`

Paths are strings with `/` between parts (Windows also accepts `\`).

- Whole files: `read`, `readLines`, `write` (replaces), `append`; for binary data `readBytes`, `writeBytes`, `appendBytes`.
- Information: `exists`, `isFile`, `isDirectory`, `size`.
- Directories: `createDirectory`, `createDirectories`, `delete` (a file or an empty directory), `deleteRecursively`, `list` (sorted names), `tempDirectory` (creates a new one).
- Paths: `join`, `fileName`, `parent`, `extension`.
- `File` (`Closeable`), from `open` (append, creating the file), `openRead`, or `create` (truncate): `readLine` (null at the end), `readAll`, `write`, `writeLine`, `close`.
- Errors throw `IOException` or its subclasses `FileNotFoundException`, `PermissionException`, and `FileExistsException`, with messages such as ``cannot read `config.json`: it does not exist``.

## `lynx:json`

- `JsonValue` and its subclasses `JsonNull`, `JsonBoolean`, `JsonNumber` (a `double`), `JsonString`, `JsonArray` (iterable), and `JsonObject` (members in insertion order).
- `parse(text)` accepts exactly RFC 8259 JSON and throws `JsonException` with the character position otherwise; `stringify(value)` and `toString()` write it without spaces. Whole numbers are written without `.0`; NaN and infinities cannot be JSON numbers.

## `lynx:testing`

- `@Test` (Specification §22.4).
- `assertEquals`, `assertNotEquals`, `assertTrue`, `assertFalse`, `assertNull`, `assertThrows` (returns the exception), and `fail`, which throw `AssertionException`. A failed `assertEquals` reports both values: `expected: 5, actual: 4`.
- `TestRunner`: `run(name, test)` reports `PASS` or `FAIL` for each test, and `finish()` prints a summary and returns the exit code. `den test` will generate a program that uses it (T17.8).

## `lynx:compiler`

For annotation processors (Specification §22.6), which run while a program compiles. A program cannot use this module at run time.

- `AnnotationProcessor` (`process(context)`) and `@Processor("ClassName")`, which links an annotation to its processor.
- `ProcessingContext`: `annotated`, `annotatedTypes`, and `annotatedFunctions` give the declarations with an annotation; `emit(declaration, source)` adds code to a declaration's module; `error` and `warning` report a problem at a declaration; `declarationOf(type)` finds the declaration a type names.
- The declarations: `Declaration` and its subclasses `TypeDeclaration`, `FieldDeclaration`, `FunctionDeclaration`, and `ParameterDeclaration`, with `TypeRef` for types and `AnnotationUse` and `AnnotationValue` for annotations.
- `SourceBuilder` builds indented source: `line(code)`, `open()`, and `close()` return the builder. `quote(text)` gives text as a string literal.

## `lynx:async`

- `delay(milliseconds)`: a `Task<void>` that finishes after that long.
- `all(tasks)`: a task of every task's value, as a `List`, in order; it fails with the first failure in order.
- `Timer.every(milliseconds, action)`: runs `action` repeatedly until `cancel()`; `stopped()` finishes when it has stopped.

## `lynx:threading`

- `Thread.start(action)`, `join()` (rethrows what the action threw), `Thread.sleep(milliseconds)`; `ThreadException` when a thread cannot start.
- `Mutex`: `lock`, `unlock`, `tryLock`, `withLock(action)`. Not reentrant.
- `AtomicLong`: `get`, `set`, `add`, `increment`, `compareAndSet`, sequentially consistent.
- The rules for sharing data between threads are in Specification §21.3.

## `lynx:system`

- `environment(name)`: the value of an environment variable, or `null` when it is not set.

## `lynx:process`

- `run(program, arguments)`: runs a program with a `List<string>` of arguments and waits for it. The program shares standard input, output, and error, and is found on `PATH` when named without a directory; no shell is involved. Returns its exit code (on Linux and macOS, 128 plus the signal's number when a signal ended it). Throws `FileNotFoundException` when the program does not exist, `PermissionException` when it may not run, and `IOException` for other failures.

## `lynx:bytes`

- `toBytes(text)` and `toText(bytes)`: text as UTF-8 in a `ubyte[]`. `toText` throws `DataException` for bytes that are not valid UTF-8.
- `ByteBuffer`: written at the end, read from the start, most significant byte first. `write` and `read` for `Byte`, `Boolean`, `Short`, `Integer`, `Long`, `Float`, `Double`, `VarInteger`, `VarLong`, `Bytes`, and `Text`, and `readUbyte` and `readUshort`; `size()` (bytes left to read), `isEmpty()`, `clear()`, and `toBytes()`.
- A read that needs more bytes than are left throws `DataException` and reads nothing.

## `lynx:networking`

- `TcpListener.listen(host, port)`, `port()`, `accept()`, `close()`.
- `TcpStream.connect(host, port)`, `read(max)`, `readAll()`, `write(data)`, `close()`; for binary data `readBytes(max)`, `readExactly(count)`, and `writeBytes(bytes)`.
- `NetworkException`. Reads and writes are `async`; Specification §21.4.

## `lynx:http`

- `Http.get(url)`, `Http.post(url, body)`, `Http.send(method, url, body)`: an `HttpResponse` (`status`, `headers` by lowercase name, `body`, `header(name)`).
- `HttpServer.listen(host, port, handler)`: the handler gives an `HttpResponse` for each `HttpRequest` (`method`, `path`, `headers`, `body`); `port()`, `close()`, `stopped()`.
- Plain HTTP only: `https` throws `NetworkException` until TLS arrives (Specification §21.5).

## `lynx:build`

The API of build files, `lynx.build.lynx` (Specification §24.2, Architecture §8). A build file sees these names without importing them; other modules import them.

- `LynxBuildContext`: `project()` (`ProjectSettings`: `setName`, `setVersion`, `setDescription`), `compiler()` (`CompilerSettings`: `setTarget(CompilerTarget.NATIVE)`, `setOptimization(Optimization.DEBUG | RELEASE)`, `setOutput(directory)`), `output()` (`OutputSettings`: `setEntry`, `setType(OutputType.EXECUTABLE | LIBRARY)`, `setName`), `addDependency(name, version)`, `addPathDependency(name, path)`, `addGitDependency(name, url, tag)`, `addTask(name, task)`, and `createInformation()`.
- `BuildTask`: `void run(BuildTaskContext task)`, a lambda or an anonymous class. `BuildTaskContext`: `getName()`, `getProjectName()`.
- `addTask` returns a `TaskHandle`; `dependsOn(name)` makes the task run after another, and can be repeated.
- `LynxBuildInformation`: the finished configuration; `toJson()` is what Den reads.
