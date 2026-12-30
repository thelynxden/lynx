# Lynx — Language Specification

**Status:** Draft 0.2. Core semantics decided; details open.  
**Source extension:** `.lynx`  
**Package manager:** Den  
**Grammar:** [Grammar.md](Grammar.md)

This document defines the Lynx language. Rules stated plainly are decisions. Items marked **Open** need a design decision before they become normative. Examples are illustrative, and standard-library APIs such as `lynx:http` or `lynx:filesystem` are proposed interfaces.

## 1. Design goals

Lynx is a Java-readable, C#-shaped language that compiles to native code: garbage-collected classes for productivity, value structs for performance, and null safety by default.

Lynx is intended to be:

- Compiled to native executables and libraries.
- Statically and strongly typed.
- Familiar to Java developers through type-first declarations and object-oriented features.
- Modern through closures, type inference, null safety, and JavaScript-inspired imports.
- Asynchronous through `async` and `await`.
- Suitable for performance-sensitive code through value structs, unboxed generics, and predictable costs.
- Supported by a standard library primarily implemented in Lynx.

Performance is a goal, not an unconditional guarantee.

## 2. Core decisions

| Area | Decision | Section |
|---|---|---|
| Memory | Tracing garbage collection for objects, arrays, strings, and closures. Structs are value types stored inline. | §9 |
| Null | Types are non-null by default. `T?` is nullable. | §7 |
| Variables | Mutable by default. `final` prevents reassignment. `var` infers the type. | §6 |
| Integers | Fixed widths, two's complement. Overflow throws in Debug builds and wraps in Release builds. | §4 |
| Text | `string` is immutable UTF-8. `character` is a Unicode scalar value. | §4 |
| Classes | Single inheritance, multiple interfaces, methods virtual unless `final`, `private`, or `static`. | §11 |
| Generics | Monomorphized: each instantiation is compiled separately, primitives are never boxed. | §15 |
| Modules | One file is one module. Declarations are private unless exported. | §19 |
| Errors | Unchecked exceptions with `try`, `catch`, `finally`, and try-with-resources. | §20 |
| Async | `async`/`await` over `Task<T>`, compiled to state machines. | §21 |
| Annotations | Java-style, declared with the `annotation` keyword. `@Override` is a built-in annotation. | §22 |

## 3. Lexical structure

### 3.1 Source text

Source files are UTF-8. Line endings may be LF or CRLF. Whitespace is insignificant except as a separator.

### 3.2 Comments

```java
// Line comment

/* Block comment. Block comments do not nest. */

/** Documentation comment, attached to the next declaration. */
```

#### LynxDoc

A documentation comment (`/** ... */`) describes the declaration right after it: a function, class, interface, struct, enum, enum constant, annotation, field, method, constructor, or top-level variable. Annotations and `export` may stand between the comment and the declaration. A `*` at the start of a line, and the space after it, are not part of the comment's text.

```java
/**
 * Takes money out of the account.
 *
 * The balance never goes below zero; see {@link deposit}.
 *
 * @param cents how much, in cents
 * @return the balance afterwards
 * @throws InvalidStateException when the balance is too low
 * @example
 * account.withdraw(200L);
 */
public long withdraw(long cents)
```

- **Description:** Markdown, up to the first block tag. Its first sentence (up to a `.` followed by a space) is the summary that lists show.
- **Block tags** start a line:

| Tag | Means |
|---|---|
| `@param name text` | A parameter. `@param <T> text` documents a type parameter. |
| `@return text` | What a function or method returns. |
| `@throws Type text` | An exception it throws, and when. |
| `@see reference` | A related declaration or link. |
| `@since version` | When it was added. |
| `@deprecated text` | That it should not be used, and what to use instead. (The `@Deprecated` annotation, §22, is what makes uses warn.) |
| `@example` | Code, on the lines after the tag, up to the next tag. |

- **Inline tags:** `{@link Name}` links to a declaration (`{@link Account.withdraw}` to a member), and `{@code text}` is code.
- The parameter's name after `@param` and the type after `@throws` are on the tag's own line. Lines in a fenced code block (```` ``` ````), and lines in an example that do not start a LynxDoc tag, are never tags, so examples can contain annotations.
- The compiler warns (E0151) about a tag it does not know, a `@param` naming no parameter or documenting one twice, and `@return` on something that returns nothing. `lynxc doc` writes HTML documentation from these comments, and the language server shows them.

### 3.3 Identifiers

An identifier starts with an ASCII letter or `_`, followed by ASCII letters, digits, or `_`. Identifiers are case-sensitive.

**Open:** Unicode identifiers.

### 3.4 Keywords

Reserved:

```text
abstract   annotation as         async      await      boolean    break
byte       case       catch      character  class      continue   default
do         double     else       enum       export     extends    false
final      finally    float      for        if         implements import
integer    interface  is         isize      long       native     new
null       private    protected  public     return     short      static
string     struct     super      switch     this       throw      true
try        ubyte      uinteger   ulong      ushort     usize      var
void       while
```

Contextual (a keyword only in one position): `from`, in imports and re-exports.

### 3.5 Literals

| Literal | Examples | Type |
|---|---|---|
| Integer | `42`, `1_000_000`, `0xFF`, `0b1010` | `integer` by default; see below |
| Long | `42L` | `long` |
| Unsigned | `42u`, `42uL` | `uinteger`, `ulong` |
| Floating | `1.0`, `2.5e-3` | `double` |
| Float | `1.0f` | `float` |
| Character | `'A'`, `'\n'`, `'\u{1F600}'` | `character` |
| String | `"Hello\n"` | `string` |
| Boolean | `true`, `false` | `boolean` |
| Null | `null` | Any nullable type |

An integer literal without a suffix takes its target's type when the value fits: `byte b = 10;` and `long n = 10;` are valid, `byte b = 300;` is a compile error. Without a target type (for example with `var`), it is `integer`. A suffixed literal always has its suffix's type. Constant expressions built from unsuffixed literals follow the same rule (§4.2).

A `-` directly in front of an integer literal is part of the literal, so the smallest value of each type can be written: `integer min = -2147483648;` and `long low = -9223372036854775808L;` are valid even though `2147483648` alone does not fit in an `integer`.

Escape sequences: `\n`, `\r`, `\t`, `\0`, `\\`, `\'`, `\"`, and `\u{XXXX}` (1 to 6 hex digits).

**Open:** string interpolation and multi-line string literals.

### 3.6 Statements and braces

Statements end with `;`. Brace placement is free; the house style, used in all examples, puts braces on their own line.

## 4. Built-in types

All built-in type names are lowercase.

| Type | Meaning |
|---|---|
| `void` | The unit type: exactly one value, carries no data |
| `boolean` | `true` or `false` |
| `byte` | 8-bit signed integer |
| `short` | 16-bit signed integer |
| `integer` | 32-bit signed integer |
| `long` | 64-bit signed integer |
| `ubyte` | 8-bit unsigned integer (raw data) |
| `ushort` | 16-bit unsigned integer |
| `uinteger` | 32-bit unsigned integer |
| `ulong` | 64-bit unsigned integer |
| `isize` | Pointer-sized signed integer |
| `usize` | Pointer-sized unsigned integer (sizes and indexes in native APIs). Every current target is 64-bit, so `isize` and `usize` are 64 bits wide. |
| `float` | 32-bit IEEE 754 floating point |
| `double` | 64-bit IEEE 754 floating point |
| `character` | One Unicode scalar value (32-bit) |
| `string` | Immutable UTF-8 text |

Library-defined types keep PascalCase names, for example `Task<T>` and `List<T>`.

### 4.1 Integer arithmetic

- Integers use two's complement.
- Overflow throws `OverflowException` in Debug builds and wraps in Release builds. Integer types have `wrappingAdd`, `checkedAdd` (null on overflow), and `saturatingAdd` methods, and the same for `Sub` and `Mul`, for code that needs the same behavior in every build (§4.5).
- Integer division or remainder by zero always throws `ArithmeticException`.
- Floating-point arithmetic follows IEEE 754: infinities and NaN, no exceptions.

### 4.2 Conversions

Implicit conversions happen only when no information can be lost:

- A signed integer to a wider signed integer (`integer` to `long`).
- An unsigned integer to a wider unsigned integer, or to a strictly wider signed integer (`ubyte` to `short`).
- `float` to `double`.
- `byte`, `short`, `integer`, and their unsigned counterparts to `double`.

In addition, an integer constant expression of type `integer` (unsuffixed literals combined with operators, and `final` variables initialized with constants; §6.4) converts implicitly to:

- any integer type that holds its value: `byte b = -128;` and `ubyte mask = 0xF0 | 0x0F;` are valid;
- `float` when its magnitude is at most 2^24, and `double` when it is at most 2^53, because those values are exact.

Constant arithmetic is computed exactly. A constant expression whose value does not fit its type, such as `2147483647 + 1` as an `integer`, is a compile error rather than a silent wrap, and so is a constant division by zero.

Every other numeric conversion uses `as`:

```java
double price = 9.99;
integer cents = (price * 100) as integer;   // truncates toward zero
ubyte low = 300 as ubyte;                   // keeps the low 8 bits: 44
```

Floating-point to integer conversion truncates toward zero and saturates at the target's range; NaN converts to `0`. Integer narrowing keeps the low bits. `as` also converts `character` to and from the integer types (`'A' as integer` is `65`); an integer that is not a Unicode scalar value (a surrogate, a negative number, or more than `0x10FFFF`) converts to U+FFFD, the replacement character.

There are no implicit conversions to or from `boolean`.

### 4.3 Strings and characters

- `string` is an immutable sequence of UTF-8 bytes, managed by the garbage collector.
- `==` on strings compares contents.
- `+` concatenates. If either operand of `+` is a `string`, the other operand is converted with `toString()`.
- `length()` returns the length in bytes, as an `integer`. `chars()` iterates characters. Strings cannot be indexed with `[]`, because byte positions and character positions differ.
- `character` holds one Unicode scalar value, not a UTF-16 code unit.

String methods (more arrive with `lynx:strings`):

| Method | Result |
|---|---|
| `length()` | Length in bytes (`integer`) |
| `isEmpty()` | `true` when the length is 0 |
| `trim()` | Without leading and trailing ASCII whitespace (space, tab, line feed, carriage return, vertical tab, form feed) |
| `toUpperCase()`, `toLowerCase()` | ASCII letters converted; all other characters unchanged |
| `contains(string)`, `startsWith(string)`, `endsWith(string)` | Substring tests (`boolean`); the empty string is contained everywhere |
| `indexOf(string)` | Byte offset of the first occurrence, or `-1`; `0` for the empty string |
| `substring(integer start, integer end)` | The bytes from `start` up to, not including, `end` |
| `chars()` | The characters, as a `character[]` |
| `compareTo(string)` | -1, 0, or 1, comparing bytes |
| `toString()` | The string itself |

`substring` throws `IndexOutOfBoundsException` when `start` is negative, `end` is past the end, `start` is after `end`, or either offset falls inside a multi-byte character.

**Open:** Unicode-aware case conversion and whitespace, which need the Unicode character tables of `lynx:strings`.

### 4.4 `void`

`void` is a real type with a single value, so it can be a type argument (`Task<void>`). A `void` function may use `return;` or reach the end of its body.

### 4.5 Methods on built-in types

Built-in types have methods (`name.trim()`, `age.toString()`). Their method sets are declared in `lynx:core` and implemented with compiler intrinsics. User code cannot add methods to built-in types. Strings have the methods in §4.3.

- Every type has `toString()`, `hashCode()`, and `equals(other)`, including structs, enums, arrays, and type parameters (whose methods are their type argument's). Objects use `Object`'s methods, which classes override; for every other value `equals` is `==`, and `hashCode` is the same for equal values (structs combine their fields, unless they declare their own; `null` is 0). Collections rely on both (StandardLibrary.md).
- Integer types have `wrappingAdd`, `wrappingSub`, and `wrappingMul`; `checkedAdd`, `checkedSub`, and `checkedMul`, which return `null` on overflow; and `saturatingAdd`, `saturatingSub`, and `saturatingMul`, which stop at the type's limits. They behave the same in Debug and Release builds. Numbers, `character`, and `string` have `compareTo(other)`, which takes the same type and returns `-1`, `0`, or `1` (strings compare byte by byte; a `NaN` compares as equal to everything), so they satisfy `Comparable` bounds (§15.2).

`toString()` produces:

- Integers: decimal digits with a leading `-` when negative.
- `boolean`: `true` or `false`.
- `character`: the character itself.
- `float` and `double`: the shortest decimal digits that read back as exactly the same value, written as a plain decimal number when 10^-7 <= |value| < 10^21 and in scientific notation otherwise. Whole numbers end in `.0`. Examples: `3.0`, `0.1`, `0.30000000000000004`, `100000000000000000000.0`, `1.0e21`, `0.00000015`, `1.0e-8`, `-0.0`. The special values are `NaN`, `Infinity`, and `-Infinity`. A `float` uses the digits that identify it as a `float`: `0.1f` prints as `0.1`.

**Open:** extension methods.

### 4.6 Default values

Some contexts need a default value: array creation, omitted struct fields, and implicit constructors.

| Type | Default |
|---|---|
| Numeric types | `0` |
| `boolean` | `false` |
| `character` | `'\0'` |
| `string` | `""` |
| Any `T?` | `null` |
| Struct | Each field's default, if every field has one |
| Enum, non-null class or interface | None. These types have no default value. |

## 5. Program structure

### 5.1 Source files

A source file contains imports followed by top-level declarations: functions, classes, interfaces, structs, enums, and variables. No class wrapper is required.

### 5.2 Entry point

The entry module contains a top-level `main` function with one of these signatures:

```java
void main()
integer main()
void main(string[] args)
integer main(string[] args)
async Task<void> main()
async Task<integer> main()
async Task<void> main(string[] args)
async Task<integer> main(string[] args)
```

- `args` holds the command-line arguments, excluding the program name.
- An `integer` result is the process exit code. Otherwise the exit code is `0`.
- An uncaught exception prints `Uncaught `, its `toString()` (type and message), and its stack trace to standard error, and exits with code `1`:

  ```
  Uncaught OverflowException: integer overflow
      at average
      at main
  ```

  Stack traces are recorded in debug builds; release builds print the first line only.
- Module initialization (§19.6) completes before `main` runs.

### 5.3 Prelude

These names, the exports of `lynx:core`, are available in every module without an import:

- `print`, `println`: generic functions written in `lynx:core` (`void println<T>(T value)`, and `println()` for an empty line)
- `Object`, `Exception`, and the built-in exception types (§20.2)
- `Task<T>`
- `Iterable<T>`, `Iterator<T>`, `Comparable<T>` (`integer compareTo(T other)`), `Closeable`
- `Action`, `Function<T, R>`, `Predicate<T>`, `Supplier<T>`, `Consumer<T>`
- The built-in annotations `Override`, `Deprecated`, `Target`, and `Retention`, with the enums `ElementType` and `RetentionPolicy` (§22)

`print` and `println` accept a value of any type and print its `toString()`; `println()` with no argument prints an empty line. A local or imported declaration with the same name shadows a prelude name.

Part of `lynx:core` is written in Lynx (stdlib/core.lynx): `print`, `println`, `Exception`, the built-in exception types, `Comparable`, and `Closeable`. The compiler adds it to every program. Its names that start with `__` belong to the compiler.

## 6. Variables and constants

### 6.1 Declarations

```java
string username = "Abdullah";       // mutable, explicit type
final integer maxPlayers = 16;      // cannot be reassigned
var score = 0;                      // mutable, inferred as integer
final var title = "Lynx";           // immutable, inferred as string
integer count;                      // declared now, assigned before use
```

General forms:

```text
[final] <Type> <name> [= <expression>];
[final] var <name> = <expression>;
```

- Variables are mutable unless declared `final`.
- `final` means the variable cannot be reassigned. It does not make the referenced object immutable.
- A local must be definitely assigned before it is read. A `final` local must be assigned exactly once.

### 6.2 Type inference with `var`

- `var` requires an initializer.
- The inferred type is the initializer's static type: `var name = "Lynx";` infers `string`, and `var player = findPlayer();` infers whatever `findPlayer` returns, including `Player?`.
- `var x = null;` and `var f = () -> 1;` are compile errors: there is nothing to infer from.
- `var` is allowed for locals and for-each variables. Fields, parameters, and return types are always written explicitly.

### 6.3 Scope and shadowing

Variables are block-scoped. A local cannot shadow another local or parameter of the same function; this is a compile error. Locals and parameters may shadow fields, which stay reachable through `this`.

### 6.4 Constants and top-level variables

Constants are `final` top-level variables or `static final` fields, named in UPPER_SNAKE_CASE by convention:

```java
final integer MAX_PLAYERS = 64;
```

When the initializer is a constant expression, the compiler folds it. Top-level variables are module state, initialized before `main` (§19.6).

## 7. Null safety

### 7.1 Nullable types

Every type is non-null unless marked with `?`:

```java
string name = "Steve";      // can never be null
string? nickname = null;    // may be null
```

`null` can only be assigned to a nullable type. A `T` converts implicitly to `T?`, never the reverse. A value that converts to `T` also converts to `T?` (`Circle` to `Shape?`, `byte` to `integer?`), and so does `S?` when `S` converts to `T`.

- Fields and array elements of a nullable type default to `null` (§4.6), so `new Player?[10]` is valid.
- A nullable value prints as `null` when it is null, and so does a bare `null`: `println(null)`, `"x" + null`.
- `a == null` and `a != null` work on any value; on a value that is never null, they are always `false` and `true`.
- Two nullable values of the same type are equal when both are null, or both hold equal values. `T?` also compares with `T`.
- `as` does not apply to a value that may be null; test it with `is` or `!= null` first, or use `!!`.

### 7.2 Working with nullable values

Members cannot be accessed directly on a `T?`. Use one of:

| Syntax | Meaning |
|---|---|
| `a?.b` | `null` if `a` is `null`, otherwise `a.b` |
| `a ?? b` | `a` if it is not `null`, otherwise `b` |
| `a ??= b` | Assigns `b` to `a` if `a` is `null` |
| `a!!` | `a` as non-null; throws `NullException` if it is `null` |

```java
string? nickname = findNickname(player);

integer length = nickname?.length() ?? 0;
string display = nickname ?? player.getName();
```

Lynx uses `!!` rather than a single postfix `!` so the assertion stays visible and cannot be confused with `!=`.

- `a?.m(x)` evaluates neither `m` nor its arguments when `a` is null. Its type is the member's type made nullable; a `void` method stays `void`.
- `a ?? b` evaluates `b` only when `a` is null. Its type is `b`'s type: `T` when `b` is a `T`, so the result is non-null, or `T?` when `b` may be null. On a value that is never null, such as a narrowed local, `a ?? b` is just `a`.
- `a ??= b` evaluates `b` only when `a` is null, and its value is `a` afterwards.
- `!!` throws `NullException` with the message `the value is null`.
- `?.` cannot be the target of an assignment: `a?.b = c` is an error.

### 7.3 Narrowing

After a check, the compiler treats a nullable local or parameter as non-null wherever the check guarantees it:

```java
void greet(string? name)
{
    if (name == null)
    {
        return;
    }

    println(name.toUpperCase());   // name is string here
}
```

Narrowing applies to locals and parameters that are not reassigned between the check and the use, and are not assigned by any lambda or anonymous class in the function. Fields are not narrowed, because another method could change them; copy a field into a local first.

- The checks are `x != null`, `x == null`, `x is T`, and combinations of them with `&&`, `||`, and `!`. A narrowed local is non-null in the `then` branch of an `if`, the `else` branch for negative checks, after the `if` when one branch cannot finish (`if (x == null) return;`), in the body of `while` and `for`, on the right of `&&` and `||`, and in the branches of `? :`.
- Assigning a local narrows it when the value is non-null, and widens it again when the value may be null. Declaring a nullable local with a non-null value narrows it at once.
- A local assigned anywhere in a loop is not narrowed when the loop starts, because a later iteration could see the assigned value; check it inside the loop.

### 7.4 Arrays and generics

- `Player?[]` is an array of nullable players. `Player[]?` is a nullable array of players.
- A type parameter `T` may be instantiated with a nullable type: `Box<string?>`. `T?` where `T` is already nullable is the same type.

### 7.5 Representation

Nullable references (objects and arrays) use the null pointer. Nullable value types (`integer?`, `string?`, `Vector3?`, enums) are stored as the value plus a presence flag; they do not allocate.

## 8. Operators

### 8.1 Precedence

From highest to lowest:

| Level | Operators | Associativity |
|---|---|---|
| 1 | Postfix: `()` `[]` `.` `?.` `!!` `++` `--` | Left |
| 2 | Prefix: `-` `+` `!` `~` `++` `--` `await` | Right |
| 3 | `as` | Left |
| 4 | `*` `/` `%` | Left |
| 5 | `+` `-` | Left |
| 6 | `<<` `>>` | Left |
| 7 | `<` `<=` `>` `>=` `is` | Left |
| 8 | `==` `!=` | Left |
| 9 | `&` | Left |
| 10 | `^` | Left |
| 11 | `\|` | Left |
| 12 | `&&` | Left |
| 13 | `\|\|` | Left |
| 14 | `??` | Right |
| 15 | `? :` | Right |
| 16 | `=` `+=` `-=` `*=` `/=` `%=` `&=` `\|=` `^=` `<<=` `>>=` `??=` | Right |
| 17 | Lambda `->` | Right |

### 8.2 Rules

- Arithmetic, bitwise, and comparison operators convert both operands to the smallest numeric type that both widen to (§4.2), and arithmetic produces that type: `byte + byte` is `byte`, `integer + uinteger` is `long`, and `float + integer` is `double`. When no type holds every value of both operands (`long + ulong`, `long + double`), the expression is an error; convert one side with `as`.
- An unsuffixed integer literal operand takes the type of the other operand when its value fits, so `b + 1` with a `byte b` is a `byte`.
- Unsigned values cannot be negated with `-`.
- `&`, `|`, and `^` also apply to two `boolean` operands, without short-circuiting.
- `<`, `<=`, `>`, and `>=` compare numbers or `character`s. Strings are ordered with `compareTo`, not with operators.
- `==` and `!=` compare two values of the same type, or two numbers after widening them to a common type, or two references when one type converts to the other (a class and its superclass).
- `a op= b` computes `a op b` and requires the result to convert implicitly back to `a`'s type: `i += 1` is valid for an `integer i`, `i += 0.5` is an error.
- `? :` has the type of its branches; numeric branches are widened to their common type.
- `&&`, `||`, `??`, and `?.` short-circuit.
- `==` compares values for primitives, strings, structs, and enums. For class instances it compares identity; use `equals()` for logical equality.
- `>>` is an arithmetic shift for signed types and a logical shift for unsigned types. The shift count is masked to the operand's bit width.
- `++` and `--` apply to integer variables, fields, and array elements.
- Assignment is an expression whose value is the assigned value.
- `x is T` tests the runtime type. `x is T name` also binds `name` as a `T` when the test succeeds.
  - `x` must be a class or interface value. `T` is a class, an interface, or a struct, which matches a boxed struct (§12.2) and binds an unboxed copy.
  - A test that can never succeed is an error, such as two unrelated classes.
  - The binding has a value only where the test is known to be true: the `then` branch of an `if`, the body of a `while`, the right side of `&&`, and the true branch of `? :`. Its scope is the enclosing `if` or `while` statement, so two tests in a row may reuse the name.
- `x as T` converts a numeric value (§4.2) or downcasts a reference. If the object is not a `T`, it throws `CastException` with a message such as `Square cannot be cast to Circle`. Casting to a struct type unboxes a copy.

Casts use `as` instead of Java's `(Type) value`, which is ambiguous with a parenthesized expression.

**Open:** operator overloading for user types.

## 9. Memory model

### 9.1 Reference and value types

| Kind | Types | Behavior |
|---|---|---|
| Reference types | Classes, interfaces, arrays, strings, closures | Allocated on the garbage-collected heap. Assignment copies the reference. |
| Value types | Primitives, structs, enums | Stored inline. Assignment copies the value. |

```java
Player a = new Player("Steve");
Player b = a;          // b and a refer to the same object
b.damage(10);          // a sees the change

Vector3 p = Vector3 { x: 1.0, y: 2.0, z: 3.0 };
Vector3 q = p;         // q is an independent copy
q.x = 5.0;             // p.x is still 1.0
```

### 9.2 Garbage collection

- Unreachable objects are reclaimed automatically. There is no `delete` and there are no destructors.
- The language does not fix a collection algorithm; see Architecture §6.
- The compiler may allocate an object on the stack when it can prove the object does not escape. This is an optimization and never changes behavior.

### 9.3 Deterministic cleanup

Resources such as files and sockets are released with `Closeable` and try-with-resources (§20.5), not by the garbage collector.

**Open:** unsafe code, raw pointers, manual allocation, pinning for FFI, weak references, and finalization.

## 10. Functions

### 10.1 Declarations

```java
integer add(integer a, integer b)
{
    return a + b;
}

void printMessage(string message)
{
    println(message);
}
```

General form:

```text
<ReturnType> <name>[<TypeParameters>](<ParameterType> <parameterName>, ...)
{
    ...
}
```

### 10.2 Parameters

Arguments are passed by value: a reference type passes a copy of the reference, a struct passes a copy of the struct. Parameters are mutable locals unless declared `final`.

### 10.3 Overloading

Functions and methods may be overloaded by parameter count and types, not by return type alone. Resolution prefers an exact match, then implicit conversions (§4.2), and among conversions, a conversion to a smaller type: a `byte` argument selects `f(integer)` over `f(long)` and `f(double)`. An unsuffixed integer literal matches `integer` exactly and any other type that holds its value by conversion. A candidate is chosen when it is at least as good as every other candidate for every argument and better for at least one. If no single candidate is best, the call is a compile error.

### 10.4 Generic functions

Type parameters follow the function name:

```java
T identity<T>(T value)
{
    return value;
}

integer n = identity(5);               // T inferred as integer
string s = identity<string>("Lynx");   // explicit type argument
```

**Open:** default parameters, named arguments, varargs, and local functions.

## 11. Classes

### 11.1 Members

```java
class Player
{
    private string name;
    private integer health = 100;
    private static integer created = 0;

    public Player(string name)
    {
        this.name = name;
        created++;
    }

    public void damage(integer amount)
    {
        health -= amount;
    }

    public integer getHealth()
    {
        return health;
    }

    public static integer getCreatedCount()
    {
        return created;
    }
}
```

- Objects are created with `new`: `new Player("Steve")`. Class values are references (§9.1): assigning one, or passing it, shares the object, and a `final` variable holding an object can still change the object's fields.
- Fields may have initializers, which run before the constructor body.
- Inside a class, members can be used without `this.` unless a local shadows them. Inherited members can be used the same way.
- `static` members belong to the class and have no `this`.

### 11.2 Visibility

| Modifier | Visible to |
|---|---|
| `public` | Any code that can see the class |
| `protected` | The class and its subclasses |
| `private` | The class only |
| (none) | Same as `private` |

Whether a top-level declaration is visible to other modules is controlled by `export` (§19), not by these modifiers.

### 11.3 Constructors

- A constructor has the class's name and no return type. Constructors may be overloaded.
- The first statement may call another constructor (`this(...)`) or the superclass constructor (`super(...)`). Otherwise `super()` is called implicitly.
- Every non-null field without a default value (§4.6) must be definitely assigned on every path through every constructor. This is what keeps non-null fields safe.
- A class that declares no constructor gets a public no-argument constructor. That is only valid when every field has an initializer or a default value.
- An object is built in this order: the superclass constructor (the `super(...)` call, or the implicit `super()`), then this class's field initializers in declaration order, then the rest of the constructor body. A constructor that starts with `this(...)` leaves all of that to the constructor it calls.
- `this(...)` and `super(...)` are only allowed as the first statement of a class constructor. An implicit `super()` needs a superclass constructor without parameters that the class can see.
- Methods called during construction are dispatched virtually, as in Java and C#, so a superclass constructor can run a subclass's override before the subclass's fields are initialized. Primitive fields read there have their default values. See §26.

### 11.4 Inheritance

```java
abstract class Shape
{
    public abstract double area();

    public string describe()
    {
        return "Shape with area " + area();
    }
}

class Circle extends Shape
{
    private double radius;

    public Circle(double radius)
    {
        this.radius = radius;
    }

    @Override
    public double area()
    {
        return 3.14159 * radius * radius;
    }
}
```

- A class extends at most one class and implements any number of interfaces. A class cannot extend itself, directly or indirectly, or extend a struct, an enum, or an interface.
- Every class implicitly extends `Object`, which provides:
  - `toString()`, which returns the class name, `@`, and `hashCode()` in hexadecimal: `Player@1f`;
  - `hashCode()`, a number that stays the same for as long as the object lives; the reference implementation numbers objects in the order they are first asked for it, starting at 1;
    - `equals(Object? other)`, which compares identity unless a class overrides it; `==` always compares identity.
- Instance methods are virtual unless they are `final`, `private`, or `static`.
- A method overrides a superclass method with the same name and parameter types. It must have the same return type, must not be less visible, and the overridden method must not be `final`.
- A `final` class cannot be extended. A `final` method cannot be overridden.
- An `abstract` class cannot be instantiated. An `abstract` method has no body, belongs to an abstract class, cannot be `static`, `private`, or `final`, and must be implemented by concrete subclasses.
- `super.method(...)` calls the superclass implementation directly, without virtual dispatch; `super.field` reads an inherited field. `super` is not a value by itself.
- `@Override` is required on a method that overrides a superclass method or implements an interface method, and is an error anywhere else, including on fields, constructors, static methods, and top-level functions.

**Open:** nested and inner classes, properties (get/set accessors), and object layout guarantees.

## 12. Interfaces

### 12.1 Declarations

```java
interface Drawable
{
    void draw();

    default void drawTwice()
    {
        draw();
        draw();
    }
}
```

- Interface members are `public`; `protected` and `private` are not allowed.
- Methods without a body are abstract. `default` methods have a body and may be overridden. A body without `default` or `static` is an error.
- `static` methods and `static final` constants are allowed; other fields and constructors are not. An interface cannot be created with `new` (anonymous classes are §12.3).
- An interface may extend several interfaces: `interface Shape extends Drawable, Named`. It cannot extend itself, directly or indirectly.
- Inside a `default` method, the interface's other methods can be called without `this.`, and `this` has the interface's type.
- If a class inherits conflicting default methods, it must override that method.

### 12.2 Implementing interfaces

Classes and structs implement interfaces with `implements`.

- A class implements every interface it names, the interfaces those extend, and every interface its superclasses implement.
- Each interface method is implemented by a `public` method with the same name, parameter types, and return type, declared in the class or a superclass, or in the struct. `@Override` is required on it (§11.4).
- If no such method exists, the most specific `default` method among the interfaces is used: a default in an interface that extends another hides that one's default. If two unrelated interfaces both provide a default, the class must override the method.
- A concrete class or struct must implement every interface method that has no default.
- A class converts to every interface it implements, an interface to every interface it extends, and an interface value to `Object`. Interface methods, and `Object`'s methods, can be called on interface values.
- Converting a struct to an interface type copies it to the heap (boxing). Later changes to the struct variable do not change the boxed copy, and the box's `toString()` is the struct's. A struct value cannot call its interfaces' `default` methods directly; convert it to the interface first. Generic code with a constrained type parameter (§15.2) avoids the copy.

### 12.3 Functional interfaces and anonymous classes

An interface with exactly one abstract method (inherited ones included, `default` and `static` methods excluded) is a functional interface and can be implemented with a lambda (§18).

Any interface can be implemented, and any non-final class extended, with an anonymous class:

```java
interface BuildTask
{
    void run();
    string getName();
}

BuildTask task = new BuildTask()
{
    @Override
    public void run()
    {
        println("Running task");
    }

    @Override
    public string getName()
    {
        return "compile";
    }
};
```

- The arguments of `new` go to a constructor of the class being extended; an anonymous class of an interface takes none. An anonymous class cannot declare constructors.
- It may declare fields and methods. Its field initializers run when the object is created, after the superclass constructor.
- Its methods use the enclosing function's variables as lambdas do (§18.2). Inside them, `this` is the anonymous object. Members of the enclosing class are not available by their plain names; copy what is needed into a local variable first.
- Anonymous classes are `final`.

## 13. Structs

### 13.1 Declarations and literals

```java
struct Vector3
{
    double x;
    double y;
    double z = 0.0;

    double length()
    {
        return Math.sqrt(x * x + y * y + z * z);
    }
}

Vector3 position = Vector3 { x: 10.0, y: 20.0, z: 30.0 };
Vector3 flat = Vector3 { x: 1.0, y: 2.0 };   // z uses its default
```

- A struct literal names the struct and initializes fields by name, in any order. A field that is not given takes its initializer, or else its type's default value (§4.6). A field with neither, such as an enum field without an initializer, must be given. Giving a field twice is an error.
- Struct members are `public` by default, while class members are `private` by default. A struct with `private` fields is created through a constructor or a static method: outside the struct, it cannot be written as a literal.
- Structs may declare methods, constructors, and static members. Inside the struct, members can be used without `this.` (§11.1).
- A constructor is called with `new`: `new Counter(5)`. A struct without constructors is created only with literals. Overloaded constructors follow §10.3.
- A constructor starts with every field set to its initializer or default value. A field that has neither must be assigned on every path through every constructor before the constructor finishes or uses `this` as a whole (passing it, returning it, or calling a method on it).
- Field initializers run each time a value is created without that field, so they cannot use `this` or other fields.
- A method receives a copy of the struct as `this` and cannot assign its fields; to change a value, return a changed copy. Constructors can assign fields of `this`.
- Static fields are shared by the whole program, like top-level variables, and are used through the struct's name: `Counter.created`. Static methods have no `this`.

### 13.2 Semantics

- Structs are value types: assignment, argument passing, and returning all copy the value (§9.1).
- Structs cannot extend or be extended. They may implement interfaces (§12.2).
- `==` compares structs field by field when every field supports `==`. `!=` is its negation.
- The default `toString()` prints the fields in declaration order, each with its own `toString()`: `Vector3 { x: 10.0, y: 20.0, z: 30.0 }`. Strings are not quoted, and a struct without fields prints as `Empty {}`. A struct that declares `string toString()` uses that instead, everywhere: in `println`, in string concatenation, and inside the text of other structs.
- A struct cannot contain itself by value, directly or indirectly.
- Fields of a `final` struct variable cannot be assigned, and neither can `final` fields outside constructors.
- Only a variable can have its fields changed: `p.x = 1` and `line.start.x = 1` change the variable's value, while `makePoint().x = 1` is an error because the change would be lost.

### 13.3 Layout

Struct fields are laid out in declaration order with the platform's natural C alignment, so a struct of primitive fields has the same layout as the equivalent C struct.

**Open:** methods that mutate a struct (for example Swift-style `mutating` methods), passing structs by reference (`ref` parameters), and packed layouts.

## 14. Enums

```java
enum Direction
{
    NORTH,
    EAST,
    SOUTH,
    WEST
}

Direction heading = Direction.NORTH;
println(heading.name());      // NORTH
println(heading.ordinal());   // 0
```

- Enums are value types. They have no default value (§4.6).
- Each enum has `name()`, `ordinal()`, and a static `values()` method, which returns a new array of every constant in declaration order. `toString()` returns the name.
- Enums compare with `==` and `!=`, but not with `<` or `>`, and work with `switch` (§16.5).

**Open:** enums with fields and methods, tagged unions (data-carrying variants), sealed class hierarchies, and full pattern matching.

## 15. Generics

### 15.1 Declarations

Classes, interfaces, structs, and functions can be generic:

```java
class Box<T>
{
    private T value;

    public Box(T value)
    {
        this.value = value;
    }

    public T get()
    {
        return value;
    }
}

Box<integer> number = new Box<integer>(100);
Box<string> text = new Box<>("Hello");    // type argument taken from the target
var other = new Box<double>(1.5);
```

### 15.2 Constraints

```java
T max<T extends Comparable<T>>(T a, T b)
{
    return a.compareTo(b) >= 0 ? a : b;
}
```

`extends` names a class or interfaces that the type argument must satisfy; several are joined with `&`: `<T extends Comparable<T> & Closeable>`. A class bound comes first, and there is at most one.

- Bounds are checked wherever type arguments are written or inferred: `Sorted<Player>` and `max(a, b)` are errors when `Player` does not satisfy them.
- Numbers, `character`, and `string` have `compareTo` (§4.5) and satisfy `Comparable` of themselves, so `max(3, 7)` and `max("a", "b")` work. Nullable types satisfy no bound.

### 15.3 Using type parameters

Inside a generic declaration, a value of type `T` can be:

- stored, passed, and returned as a `T`, or as a `T?`;
- printed and concatenated (`toString()` works on every `T`), and compared with `==` and `!=` (with its type argument's own equality);
- used through its bounds: `T extends Shape` has `Shape`'s fields and methods, and `T extends Comparable<T>` has `compareTo`.

It does not convert to other types, and has no default value, so `new T[n]` is an error (use `new T?[n]`). A type parameter may be instantiated with a nullable type (§7.4).

- The type parameters of a class, interface, or struct are in scope in its instance members, not its static ones. Static fields are shared by every instantiation.
- A generic method (`Box<R> map<R>(Mapper<T, R> f)`) is called directly, not through a method table, so it cannot be `abstract`, override, or be overridden.
- A class implements a generic interface at most once: `Comparable<A>` and `Comparable<B>` together are an error.
- `is`, `as`, and type patterns can test generic classes and structs (`object is Box<integer>`), but not generic interfaces with type arguments (`object is Source<string>` is an error), because a class's method table for an interface is the same for every type argument.

### 15.4 Inferring type arguments

Type arguments can be written (`max<string>(a, b)`, `new Box<integer>(1)`, `Pair<integer, string> { ... }`) or left to the compiler:

- A generic function's are inferred from its arguments. Numbers of different types infer their common type (§8.2): `max(3, 7.5)` uses `double`. An integer constant infers `integer` (or `long` when it does not fit), unless another argument chose a numeric type that it then converts to.
- A lambda argument with an expression body can decide a type argument through its value: `box.map(s -> s.length())` makes `R` an `integer`.
- A bare `null` argument infers `Object?`.
- `new Box<>(...)` takes its type arguments from the target type (`Box<string> b = new Box<>("x")`), or else infers them from the constructor's arguments. A struct literal without type arguments does the same with its target and fields.
- Arguments that give conflicting types (`pick(1, "a")`), or no information, are an error that asks for the type arguments to be written.

### 15.5 Implementation

Generics are monomorphized: each distinct set of type arguments produces specialized code. Unlike Java, `Box<integer>` stores an `integer` directly, with no boxing and no type erasure. The cost is larger binaries when there are many instantiations.

- Generic types are invariant: `List<Circle>` is not a `List<Shape>`.
- There are no raw types: a generic type always has type arguments, written or inferred.
- Generic code that instantiates itself with ever deeper type arguments (`Node<T>` making a `Node<Node<T>>`) is a compile error, reported when type arguments nest more than 24 levels.
- Names of instantiations include their type arguments: `Box<integer>` in stack traces, and `Pair<integer, string> { first: 1, second: one }` from a generic struct's `toString()`.

**Open:** declaration-site variance and specialization.

## 16. Control flow

### 16.1 Conditionals

```java
if (health <= 0)
{
    println("Defeated");
}
else if (health < 20)
{
    println("Low health");
}
else
{
    println("Healthy");
}

string status = health > 0 ? "alive" : "defeated";
```

### 16.2 Loops

```java
while (queue.hasNext())
{
    process(queue.next());
}

do
{
    line = readLine();
}
while (line != null);

for (integer i = 0; i < 10; i++)
{
    println(i);
}

for (string name : names)
{
    println(name);
}
```

The for-each loop accepts arrays and any `Iterable<T>` (`lynx:core`): it calls `iterator()` once, then `hasNext()` before and `next()` for each iteration. Its loop variable is a fresh variable on each iteration, so a lambda that captures it sees that iteration's value. The variable's declared type must be one the elements convert to (`for (long n : integers)`, `for (Animal a : cats)`), or `var`. The array is computed once, before the first iteration.

### 16.3 Jumps

- `break` exits the innermost loop or `switch` statement.
- `continue` skips to the next iteration of the innermost loop.
- `return` exits the function, running any enclosing `finally` blocks first.

**Open:** labeled `break` and `continue`.

### 16.4 Conditions

Conditions in `if`, `while`, `do`, `for`, and `? :` must have type `boolean`. There is no truthiness: `if (count)` is a compile error.

### 16.5 Switch

`switch` uses arrows and never falls through. It can be a statement or an expression:

```java
switch (direction)
{
    case NORTH, SOUTH -> println("Vertical");
    case EAST, WEST ->
    {
        println("Horizontal");
    }
}

string label = switch (code)
{
    case 200 -> "OK";
    case 404 -> "Not Found";
    default -> "Unknown";
};

string kind = switch (shape)
{
    case Circle c -> "circle with radius " + c.getRadius();
    case null -> "nothing";
    default -> "some other shape";
};
```

- A switch works on integers, characters, strings, booleans, and enums, and with type patterns on class and interface values. A switch on a class or interface value matches only type patterns (and, from Phase 10, `null`).
- A type pattern (`case Circle c`) is its own case: it cannot share the case with other patterns. Its variable is in scope in that arm only. Cases are tried in order, so a superclass pattern before a subclass pattern catches the subclass too. With no sealed types yet, a switch expression over objects needs a `default`.
- A case matches constants, enum constants (written without the enum name), `null`, or a type pattern (`Circle c`) that binds the value when it matches. A value may appear in only one case, and a switch has at most one `default`, which runs when no case matches wherever it is written.
- The value is computed once, and cases are tried in order.
- An arm is an expression, a block, or `throw`. In a switch expression, an arm must produce a value, so it is an expression or `throw`.
- A switch expression must be exhaustive: it covers every enum constant (or both `boolean` values) or has a `default`. A switch statement does not need to be. An exhaustive switch statement counts as covering every path, so a variable assigned in every arm is definitely assigned after it.
- Inside a switch statement, `break` leaves the switch and `continue` continues the enclosing loop, as in Java and C#.
- The arms of a switch expression have the expected type when there is one; otherwise they must have the same type, or numeric types with a common type (§8.2).
- A switch over a nullable value with no `case null` throws `NullException` when the value is `null`. Its other cases match the non-null value. `case null` on a value that is never null is an error.

## 17. Arrays and collections

### 17.1 Arrays

```java
integer[] numbers = [1, 2, 3];
double[] samples = new double[256];        // filled with 0.0
string[][] grid = [["a", "b"], ["c", "d"]];

numbers[0] = 10;
println(numbers.length());
```

- `T[]` is a fixed-length, garbage-collected reference type. Assigning or passing an array shares it, and `==` compares identity. Elements of a `final` array variable can still be assigned.
- An array literal takes its element type from its target (`byte[] b = [1, 2]`, a parameter, a return type, or a field). Without a target (`var`), its elements decide: they must share one type, or be numbers with a common type (§8.2), so `var x = [1, 2.5]` is a `double[]`. An empty literal needs a target.
- Lengths and indexes are `integer`s; `length()` returns the length.
- Every access is bounds-checked and throws `IndexOutOfBoundsException` when out of range, such as `index 3 is out of range for an array of length 3`. The optimizer may remove checks it can prove unnecessary. `new T[n]` with a negative `n` throws `IndexOutOfBoundsException` too.
- `new T[n]` fills the array with default values (§4.6), so it only works for element types that have one; a struct element gets its fields' initializers. `new Player[10]` is a compile error; use `Player?[]`, an array literal, or a `List<Player>`. `new T[n][]` makes an array of arrays, whose `T[]` elements have no default, so it needs nullable elements (Phase 10).
- Array types are invariant: a `Circle[]` is not a `Shape[]`.
- `toString()` lists the elements with their own `toString()`: `[1, 2, 3]`, `[[a, b], [c, d]]`.
- In an assignment such as `a[i()] += f()`, the array and index are computed once, before the value, from left to right.

### 17.2 Collections

Growable collections live in `lynx:collections`: `List<T>`, `Map<K, V>`, and `Set<T>` (StandardLibrary.md). Lists and sets implement `Iterable<T>` and work with for-each. Maps and sets hash keys with `hashCode()`, compare them with `equals()` (§4.5), and iterate in the order keys were first added.

```java
import { List, Map } from "lynx:collections";

List<string> names = new List<>();
names.add("Ada");

Map<string, integer> scores = new Map<>();
scores.put("Ada", 100);
integer? score = scores.get("Bob");    // null when the key is missing
```

## 18. Lambdas and closures

### 18.1 Syntax

```java
Action action = () ->
{
    println("Hello");
};

IntegerOperation explicit = (integer a, integer b) ->
{
    return a + b;
};

IntegerOperation concise = (a, b) -> a + b;
Function<string, integer> length = s -> s.length();
```

- A lambda's type always comes from its target, which must be a functional interface (§12.3): the declared type of a variable or field, a parameter, a return type, or an array element. A nullable target (`Runner?`) means its interface. `var` cannot take a lambda.
- Parameter types are inferred from the interface's method. A written parameter type must be exactly that type.
- A lambda body is a single expression or a block. `return` in a block returns from the lambda, and `break` and `continue` cannot leave it. An expression body for a `void` method is evaluated for its effect.
- When overloads differ in the parameter that takes a lambda, the overload whose functional interface takes as many parameters as the lambda is chosen.

### 18.2 Capture

- Lambdas capture enclosing locals by reference: they see later changes and may modify them. The compiler moves captured variables that are modified to the heap.
- A variable declared inside a loop body, and a for-each variable, is a new variable on each iteration, so each iteration's lambdas capture their own. The variable of a classic `for` loop is one variable for the whole loop.
- A `final` variable cannot be assigned inside a lambda, which could run more than once.
- `this` inside a lambda refers to the enclosing instance, and so do the enclosing class's members used by their plain names. A struct's `this` is a value that its methods cannot change, so a lambda copies it; a lambda in a struct constructor cannot use `this`.
- Captured variables stay alive as long as the closure is reachable (§9.2).
- A lambda is an object of a compiler-made class that implements its interface. `toString()` shows that class's name, such as `lambda#3`, which is also how it appears in stack traces.

**Open:** method references (`Player::getName`) and structural function types such as `(integer) -> integer`.

## 19. Modules

### 19.1 Modules

Each `.lynx` file is a module. Top-level declarations are private to their module unless exported.

### 19.2 Imports

```java
import { Http, HttpResponse } from "lynx:http";            // named
import { HttpClient as Client } from "lynx:http";          // aliased
import * as Files from "lynx:filesystem";                 // namespace
import Database from "./database.lynx";                   // default
import { Player } from "./models/player.lynx";            // relative
import { Logger } from "../utils/logger.lynx";
import { Connection } from "sqlite";                      // package dependency
import "./initialization.lynx";                           // side effect only
```

Module specifiers:

| Specifier | Resolves to |
|---|---|
| `lynx:<name>` | A standard-library module. The `lynx:` prefix is reserved. |
| `./...` or `../...` | A file relative to the importing file. The `.lynx` extension is required. |
| `<package>` or `<package>/<path>` | A dependency declared in the project configuration and resolved by Den. |

Absolute file paths are not allowed.

- `lynx:<name>` is the file `<name>.lynx` in the toolchain's standard library (`lib/stdlib`). `lynx:core` is built into the compiler.
- A relative specifier is relative to the directory of the importing file.
- A package specifier `name` means the package's entry module; `name/path.lynx` means a file in the package's source directory. Den lists the packages in the build plan (Architecture §2.2); without a plan, there are none.
- A module imported several times, under any specifier, is one module.
- A specifier that names no module is an error.

### 19.3 Exports

```java
export string formatName(string name)
{
    return name.trim().toUpperCase();
}

export class Logger
{
    public void info(string message)
    {
        println("[INFO] " + message);
    }
}

export default class Database
{
    public void connect()
    {
        println("Connected.");
    }
}

export { Player, Team as Squad } from "./models/player.lynx";   // re-export
```

- Functions, classes, interfaces, structs, enums, and top-level variables can be exported. Importers can read an exported variable but not reassign it.
- A module has at most one default export. The importer chooses its local name. A default export is not also exported under its own name.
- An exported declaration cannot expose a non-exported type in its signature: a function's parameters and result, a variable's type, or the superclass, interfaces, and non-private members of a class, interface, or struct.
- Importing a declaration that is not exported, or a name the module does not export, is an error. A re-export makes another module's export part of this module's exports, under the same or a new name.

### 19.4 Names

- Importing two declarations under the same local name is a compile error; rename one with `as`. Importing the same declaration twice, such as through a re-export, is allowed.
- An import cannot have the name of one of the module's own top-level declarations.
- Members of a namespace import are accessed with a dot: `Files.read("config.json")`, `Files.VERSION`, `new Files.Reader(...)`, and types such as `Files.Reader`.
- Each module has its own top-level names: two modules may both declare a private `helper()` or `Logger`.
- Inside a module, a name means, in this order: a local variable or parameter, a member of the enclosing class or struct, a top-level declaration of the module, an import, then the prelude (§5.3).

### 19.5 Cycles

Modules may import each other in cycles. Types and functions in a cycle can refer to each other freely.

### 19.6 Initialization

- Top-level variables are initialized once, before `main` runs.
- Imported modules are initialized before the modules that import them. A side-effect import exists to force this for a module whose exports are not used. Within a module, initializers run in declaration order.
- An initializer always runs after the initializers of the variables it uses, directly or through the functions it calls (including constructors and the field initializers they run), in any module, even one declared later. Calls through method tables are not followed. Constants (`final` variables with constant values) need no initializer.
- Within an import cycle, initialization follows these dependencies too. If two initializers depend on each other, directly or indirectly, it is a compile error, which also covers an initializer that uses its own variable.

### 19.7 Referenceable Lynx

A `.r.lynx` file shows what a module offers, without its code. Editors open it for go to definition into a package or the standard library, so that a reader sees the interface and its documentation instead of the implementation:

```java
// Referenceable Lynx: what "text" offers, without its code.
// Lynx wrote this file; changing it does nothing.

import { List } from "lynx:collections";

/**
 * Splits a name into its words, whatever style it is written in.
 */
export List<string> words(string name);
```

- It has the module's exported declarations in their order, as they are written in the source, with their documentation comments and annotations. A `;` stands for each body.
- Classes, interfaces, and structs have their `public` and `protected` members. A struct with `private` fields has a comment that says so, because it cannot be written as a literal (§13.1).
- `final` variables and struct fields keep a literal value; other initializers are left out.
- Imports that the rest uses, and re-exports, stay.
- In the standard library, each function, type, and method has the address of its page in the reference above it.
- It is not a module: programs cannot import it, and the compiler does not read it. The language server writes these files (Architecture §2), and `lynxc reference` prints one.

## 20. Exceptions

### 20.1 Throwing and catching

```java
import * as Files from "lynx:filesystem";
import { IOException, FileNotFoundException, PermissionException } from "lynx:filesystem";

void loadConfig()
{
    try
    {
        string content = Files.read("config.json");
        println(content);
    }
    catch (FileNotFoundException | PermissionException error)
    {
        println("Cannot open configuration: " + error.message);
    }
    catch (IOException error)
    {
        throw new ConfigException("Configuration unreadable", error);
    }
    finally
    {
        println("Operation completed.");
    }
}
```

- `throw` takes a non-null value of a type that extends `Exception`. It is a statement, and also an arm of a `switch` (`default -> throw new InvalidStateException("...")`).
- Catch clauses are tried in order. A clause that can never match, because an earlier clause catches a supertype, is a compile error.
- `catch (A | B error)` catches either type. The alternatives cannot be subclasses of each other. The catch variable is `final`, and its type is the closest class both extend.
- An exception that no clause catches goes on to the enclosing `try`, in this function or a caller, after running `finally`.
- `finally` always runs: after normal completion, after an exception, and on `return`, `break`, or `continue`. A `return` inside `finally` is a compile error, because it would silently discard an exception. An exception thrown inside `finally` replaces the one in flight.
- The body of a `try` may stop at any point, so a variable it assigns is not definitely assigned in a `catch` or `finally`, or after the statement unless every path assigns it.

### 20.2 Exception types

`Exception` (in `lynx:core`) has `message: string`, `cause: Exception?`, and a stack trace. Built-in subclasses include `ArithmeticException`, `OverflowException`, `NullException`, `IndexOutOfBoundsException`, `CastException`, and `InvalidStateException`. Library modules define their own, such as `IOException` in `lynx:filesystem`.

- `Exception` and each built-in type have the constructors `()`, `(string message)`, and `(string message, Exception? cause)`. `message` and `cause` are `public final` fields.
- `getStackTrace()` returns the functions that were running when the exception was created, innermost first, one `\n    at name` line each, or `""` in release builds.
- `toString()` is the type name, then `: ` and the message when there is one: `IndexOutOfBoundsException: index 3 is out of range for an array of length 3`.
- `OverflowException` extends `ArithmeticException`, so `catch (ArithmeticException e)` catches overflow too.
- The runtime throws them for its own errors: `ArithmeticException` for integer division by zero, `OverflowException` for integer overflow in debug builds, `IndexOutOfBoundsException` for array indexes, negative array lengths, and `substring`, `NullException` for `!!` and switches on null, and `CastException` for `as`.

### 20.3 Unchecked exceptions

All exceptions are unchecked. Functions do not declare what they throw.

### 20.4 Fatal errors

Running out of memory and stack overflow terminate the process. They are not exceptions and cannot be caught.

### 20.5 Try-with-resources

```java
try (File file = Files.open("data.bin"))
{
    process(file);
}
```

Each resource must implement `Closeable`, and is `final`. Resources are closed in reverse order of declaration when the block exits, normally, by an exception, or by `return`, `break`, or `continue`. If `close()` throws while another exception is already propagating, the original exception wins; otherwise the exception from `close()` propagates. Catch and finally clauses of a try-with-resources run after the resources are closed.

## 21. Asynchronous programming

### 21.1 Async functions

```java
import { Http, HttpResponse, NetworkException } from "lynx:http";

async Task<string> fetchData()
{
    HttpResponse response = await Http.get("https://example.com/api");
    return response.body;
}

async Task<void> main()
{
    try
    {
        string data = await fetchData();
        println(data);
    }
    catch (NetworkException error)
    {
        println(error.message);
    }
}
```

- An `async` function's declared return type is `Task<T>`. Its body returns a `T`; for `Task<void>` it returns nothing. Methods (of classes and structs) and generic functions can be `async`; abstract methods and lambdas cannot.
- `await` can only be used directly inside an `async` function (not in a lambda within one). It suspends the function until the task completes, then yields the task's value or rethrows its exception. `try`, `catch`, and `finally` work across `await`.
- Calling an `async` function starts it immediately and returns a running `Task<T>`, as in C# and JavaScript (unlike Rust, where futures do nothing until awaited). It runs until its first `await` of an unfinished task.
- Synchronous code can block on a task with `task.wait()`, which runs the event loop until the task finishes. Doing so inside an `async` function produces a warning (E0150).
- The compiler turns each `async` function into a state machine; suspending does not block a thread.

`Task<T>` (lynx:core):

| Member | Meaning |
|---|---|
| `new Task<T>()` | A task that has not finished, for code that finishes it itself |
| `complete(value)`, `complete()` | Finishes it with a value (`complete()` for `Task<void>`); finishing a finished task throws `InvalidStateException` |
| `fail(exception)` | Finishes it with an exception |
| `isDone()`, `isFailed()` | Whether it has finished, and whether by throwing |
| `wait()` | Blocks until it finishes; returns its value or throws its exception |

### 21.2 Executor

Each thread has an event loop, made the first time a task there needs it. It runs continuations in the order tasks finish, then waits for the next timer or network operation. An `async main` runs on the main thread's loop, and the program exits when `main`'s task completes, even if other tasks are still waiting; an exception that escapes it is reported like any uncaught exception (§5.2). `task.wait()` runs the same loop.

Tasks belong to the thread that made them: awaiting, waiting for, or finishing a task from another thread is a race (§21.3). lynx:async has `delay(milliseconds)`, `all(tasks)` (a task of every value, in order), and `Timer.every(milliseconds, action)`. Timers finish in the order they are due, and those due together in the order they started.

### 21.3 Threads and data races

lynx:threading starts threads (`Thread.start(action)`, `join()`, `Thread.sleep`), and has `Mutex` (`lock`, `unlock`, `tryLock`, `withLock`; not reentrant) and `AtomicLong` (`get`, `set`, `add`, `increment`, `compareAndSet`). `join()` rethrows what the thread's action threw.

Threads share every object. The rules for sharing:

- **Synchronization:** unlocking a mutex happens before the next lock of it; every atomic operation is sequentially consistent (all threads agree on one order of them); `Thread.start` happens after everything before it in the starting thread, and everything a thread did happens before `join()` returns. What one thread writes before such an edge, another reads after it.
- **Data races** are two accesses to the same variable, field, or array element from different threads, at least one a write, with no such edge between them. A race is a bug, but it is not undefined behavior: the program stays memory-safe, as in Java and Go. A racy read returns some value that was written to that location. References and values up to 64 bits are never torn; a `string` or a struct can mix the parts of different writes.
- The runtime's own state (exception handling, stack traces, the event loop, open files) is safe to use from every thread.

### 21.4 Networking

lynx:networking has TCP connections: `TcpListener.listen(host, port)` (port 0 picks one; `port()` tells which), `accept()`, `TcpStream.connect(host, port)`, `read(max)` (`""` once the other side has closed), `readAll()`, and `write(data)`. Reads and writes are asynchronous and run on the thread's event loop; failures throw `NetworkException`. Text is read and written as strings, and a read may end inside a multi-byte character that the next read completes; binary data is `ubyte[]`, with `readBytes(max)`, `readExactly(count)`, and `writeBytes(bytes)`. A socket belongs to the thread that made it.

### 21.5 HTTP

lynx:http has an HTTP/1.1 client (`Http.get(url)`, `Http.post(url, body)`, `Http.send(method, url, body)`, giving an `HttpResponse` with `status`, `headers`, and `body`) and a server (`HttpServer.listen(host, port, handler)`, where the handler turns an `HttpRequest` into an `HttpResponse`; an exception in it answers 500). Each request uses its own connection.

**TLS is not provided yet:** `https` URLs throw `NetworkException`. The decision (TASKS T19.7): TLS will come from a TLS library bundled with the runtime and built like the garbage collector, with each system's certificate store, rather than from each system's own TLS.

**Open:** task cancellation, structured concurrency, and a thread-pool executor.

## 22. Annotations

Annotations attach metadata to declarations, as in Java. The one difference is the declaration keyword: Lynx uses `annotation` where Java uses `@interface`.

### 22.1 Using annotations

```java
import { Test } from "lynx:testing";

class Account
{
    @Override
    public string toString()
    {
        return "Account";
    }

    @Deprecated(message = "Use connectAsync instead", since = "1.2.0")
    public void connect()
    {
    }
}

@Test
void addsNumbers()
{
}
```

An annotation use has one of three forms:

| Form | Example | Meaning |
|---|---|---|
| Marker | `@Override` | No elements given |
| Single value | `@Retention(RetentionPolicy.SOURCE)` | Sets the element named `value` |
| Named elements | `@Deprecated(message = "...", since = "1.2.0")` | Sets elements by name |

- Array-valued elements take an array literal: `@Target([ElementType.METHOD, ElementType.FUNCTION])`.
- Element values must be compile-time constants: literals, constants (`final` variables with constant values), constant expressions, enum constants, other annotations, or arrays of these. Each value must have its element's type, as if assigned to it.
- Giving an element that does not exist, or the same element twice, is a compile error, and so is leaving out an element that has no `default`.
- An annotation can be named through a namespace import: `@Testing.Ignore`.
- Annotations may appear on classes, interfaces, structs, enums, annotation declarations, functions, methods, constructors, fields, parameters, and local or top-level variables. They are written before the other modifiers by convention.
- Applying the same annotation twice to one declaration is a compile error.

### 22.2 Declaring annotations

```java
@Target([ElementType.FUNCTION, ElementType.METHOD])
@Retention(RetentionPolicy.METADATA)
export annotation Benchmark
{
    integer iterations() default 1000;
    string name() default "";
}

@Benchmark(iterations = 50)
void sortLargeList()
{
}
```

- An annotation is declared with the `annotation` keyword. It is a top-level declaration and is exported and imported like any other.
- Each element is declared like a method with no parameters and no body. `default` gives a value used when the element is omitted. An element without a default must be supplied at every use.
- Element types are limited to primitives, `string`, enums, annotation types, and one-dimensional arrays of these. (Annotation-typed elements are not implemented yet: there is no syntax yet for a nested annotation value.)
- Annotations cannot extend anything, cannot be extended, and contain only elements: no fields, constructors, or methods with bodies.
- Annotations are written before every other modifier, including `export`: `@Target([...]) export annotation Benchmark`.

### 22.3 Meta-annotations

Two built-in annotations configure an annotation declaration:

| Meta-annotation | Values | Default when omitted |
|---|---|---|
| `@Target` | One or more `ElementType` constants: `CLASS`, `INTERFACE`, `STRUCT`, `ENUM`, `ANNOTATION`, `FUNCTION`, `METHOD`, `CONSTRUCTOR`, `FIELD`, `PARAMETER`, `VARIABLE` | Every kind of declaration |
| `@Retention` | One `RetentionPolicy` constant (below) | `METADATA` |

| `RetentionPolicy` | Kept until |
|---|---|
| `SOURCE` | Compilation of the current module only. Discarded afterwards. |
| `METADATA` | Stored in the compiled package's metadata, so the compiler sees it when compiling dependent packages and tools such as Den can read it. Not present in the executable. |
| `RUNTIME` | Reserved. It will keep the annotation in the executable once reflection is designed; using it today is a compile error. |

Using an annotation on a declaration kind its `@Target` does not list is a compile error.

### 22.4 Built-in annotations

| Annotation | Declared in | Target | Retention | Meaning |
|---|---|---|---|---|
| `@Override` | `lynx:core` | `METHOD` | `SOURCE` | Required on a method that overrides a superclass method or implements an interface method; an error anywhere else (§11.4). |
| `@Deprecated(message, since)` | `lynx:core` | All | `METADATA` | Every use of the declaration produces a warning, including from other modules and packages, except inside declarations that are deprecated themselves. Both elements default to `""`; the warning shows them when given. |
| `@Target` | `lynx:core` | `ANNOTATION` | `SOURCE` | See §22.3. |
| `@Retention` | `lynx:core` | `ANNOTATION` | `SOURCE` | See §22.3. |
| `@Test` | `lynx:testing` | `FUNCTION`, `METHOD` | `METADATA` | Marks a parameterless `void` function or instance method as a test for `den test`, which runs those in the program's modules and in every `*_test.lynx` file of the source directory. |

`@Override` itself is an ordinary annotation declaration in `lynx:core`; the compiler gives it its meaning:

```java
@Target([ElementType.METHOD])
@Retention(RetentionPolicy.SOURCE)
export annotation Override
{
}
```

### 22.5 Meaning

Annotations never change what a program does on their own. The compiler acts on the built-in annotations; user-defined annotations are metadata for tools such as Den, test runners, and linters.

An annotation can name an annotation processor (§22.6), which adds declarations to the program. It never changes what existing code does.

**Open:** reflection and `RUNTIME` retention, repeatable annotations, and annotations on enum constants and import declarations.

### 22.6 Annotation processors

An annotation processor is Lynx code that runs while a program compiles. It reads the declarations that carry an annotation and generates new ones. [AnnotationProcessors.md](AnnotationProcessors.md) describes the design, and `lynx:compiler` ([StandardLibrary.md](StandardLibrary.md)) is what processors are written with.

```java
// json.lynx
@Processor("JsonProcessor")
export annotation Json
{
}

class JsonProcessor implements AnnotationProcessor
{
    @Override
    public void process(ProcessingContext context)
    {
        for (TypeDeclaration type : context.annotatedTypes("Json"))
        {
            context.emit(type, "class " + type.name() + "Json\n{\n}");
        }
    }
}
```

- `@Processor` on an annotation declaration names a class of the same module that implements `AnnotationProcessor` and has a public constructor without parameters.
- Processors see declarations: names, types, signatures, documentation, and annotations with their values. They do not see function bodies.
- Generated source becomes part of the module of the declaration it was generated for. It shares the module's names, private ones too, and may import more. It holds top-level declarations, which follow every rule of the language, including `export`. A name that already exists is an error, as anywhere.
- Existing declarations are never changed or removed. `main` cannot be generated.
- Processing runs in rounds: annotated declarations that one round generates are processed in the next. More than ten rounds are an error.
- A processor's output depends only on the declarations it is given. It cannot use files, the network, other processes, the clock, or the environment, and the steps and memory it may use are limited.
- Processors are compiled before anything is generated, so their modules cannot use generated code.
- Processors are not part of the program. A program that runs something from `lynx:compiler` itself is an error.
- `lynxc expand` prints the generated code.

## 23. Native interop

`native` declares a function implemented outside Lynx with the C ABI:

```java
native integer abs(integer value);
```

Until pointers and the unsafe model are designed, only primitive types and structs of primitives may appear in `native` signatures.

**Open:** pointer types, `unsafe` blocks, linking options, callbacks from C, and exact ABI guarantees.

## 24. Build configuration

A project uses either `lynx.yaml` for declarative configuration or `lynx.build.lynx` for programmatic configuration. They are alternatives; if both exist, `lynx.build.lynx` takes precedence. See Architecture §8 for how build files run.

### 24.1 YAML

```yaml
Project:
  Name: MyApplication
  Version: 1.0.0

Compiler:
  Target: Native
  Optimization: Release
  Output: build/

Source:
  Entry: src/main.lynx
  Directories:
    - src/

Storage:
  Mode: Global
  Directory: null

Dependencies:
  - Name: sqlite
    Version: 1.0.0

Build:
  Clean: true
  DebugSymbols: false
  Warnings: true
  Parallel: true

Output:
  Type: Executable
  Name: MyApplication
```

Configuration keys use PascalCase; an unknown key is an error that names its line and the keys allowed there.

| Key | Meaning | Default |
|---|---|---|
| `Project.Name`, `Project.Version` | The package's name and semantic version (without `v`). Required. A dependency's name matches `^[a-z][a-z0-9_-]*$` | — |
| `Project.Description` | Free text | empty |
| `Project.License`, `Project.Repository`, `Project.Keywords` | Shown by the registry: a license such as `MIT`, an `https://` address, and up to 5 topics of 2 to 24 lowercase letters, digits and `-` | empty |
| `Compiler.Target` | `Native`, the only target so far | `Native` |
| `Compiler.Optimization` | `Debug` checks integer overflow (§4.1); `Release` optimizes and wraps | `Debug` |
| `Compiler.Output` | Directory of the built executable, relative to the project | `build/` |
| `Source.Entry` | The module with `main`, or a library's module that importers load | `src/main.lynx` |
| `Source.Directories` | Source directories | `[src/]` |
| `Storage.Mode`, `Storage.Directory` | `Global` or `Project` storage (Architecture §7); `Directory` defaults to `.lynx` in `Project` mode | `Global` |
| `Dependencies` | A list of packages: `Name`, and exactly one of `Version` (a minimum registry version), `Path` (a directory, relative to the project), or `Git` (with exactly one of `Tag` or `Commit`) | none |
| `Build.Clean` | `true` rebuilds every time, ignoring the build cache | `false` |
| `Build.Warnings` | `false` hides compiler warnings | `true` |
| `Build.DebugSymbols`, `Build.Parallel` | Accepted, with no effect yet | `false`, `true` |
| `Output.Type` | `Executable`, or `Library` for a package other projects use | `Executable` |
| `Output.Name` | The executable's name (`.exe` is added on Windows) | `Project.Name` |

### 24.2 Programmatic build

```java
LynxBuildInformation build(LynxBuildContext ctx)
{
    ctx.project()
        .setName("MyApplication")
        .setVersion("1.0.0");

    ctx.addTask("prepare", task ->
    {
        println("Preparing the project...");
    });

    return ctx.createInformation();
}
```

`BuildTask` is a functional interface with one method, `void run(BuildTaskContext task)`, so a task can be a lambda or an anonymous class. A build file sees the build API, the `lynx:build` module ([StandardLibrary.md](StandardLibrary.md)), without importing it; Den runs every task, each after the tasks it `dependsOn`, before it compiles the project.

### 24.3 `project.lynxb`

One build file that replaces §24.1 and §24.2, which Den still reads for now (Phase 28; the reasons are in [BuildFiles.md](BuildFiles.md)). `den build`, `run`, `test`, `doc`, `metadata`, and `clean` use it, with `--profile` where they build, and dependencies can have it. `den task <name>` runs a task and `den tasks` lists them. `den new` creates it, and `den add`, `remove`, and `update` change only the text of the dependency. `den migrate` makes it from the older files, and `den fmt` formats it, along with the project's source code. `den publish` puts a `lynx.yaml` with the fixed part into the package instead of it, which registries and older versions of Den read. A directory with `project.lynxb` cannot have one of the other files.

```
file       = { statement } ;
statement  = setting | block | let | include | import | when | profile | task ;
setting    = path ( "=" | "+=" ) value ;
block      = path "{" { setting | block } "}" ;
let        = "let" name "=" value ;
include    = "include" text ;
import     = an import of §19, with its ";" ;
when       = "when" condition "{" { setting | block | when } "}" ;
profile    = "profile" name "{" { setting | block | when } "}" ;
task       = "task" name "{" { setting | "run" "{" Lynx code "}" } "}" ;

condition  = both { "||" both } ;
both       = comparison { "&&" comparison } ;
comparison = value ( "==" | "!=" ) value ;

value      = text | number | "true" | "false" | path | list | env | source ;
list       = "[" [ value { separator value } [ separator ] ] "]" ;
separator  = "," | a line break ;
env        = "env" "(" text ")" [ "??" value ] ;
source     = "path" "(" value ")"
           | "git" "(" value "," ( "tag" | "commit" ) "=" value ")" ;
path       = name { "." name } ;
name       = a letter or "_", then letters, digits, "_", and "-" ;
```

- **Lines:** a statement ends with its line, or before the `}` of its block. A list, and the arguments of `git` and `path`, can continue on the next line. Comments are `//` and `/* */`. The file is UTF-8.
- **Text** is in `"` on one line, with the escape sequences of §3.5 and `\$`, or in `"""` over several. There, a line break after the opening quotes, the line of the closing ones, and the indentation that all lines share are not part of it. `${value}` puts a value into the text.
- **Order:** settings apply from top to bottom, and a later one replaces an earlier one. `+=` adds to a list. A setting or `let` can be used only after it is set; settings with a default have it from the start. A `let` name has one value.
- **Names without quotes** are choices (`release`), `let` names, or settings. Text always needs quotes.
- **`include`** applies the statements of another file, relative to the including one, in its place. An included file has no tasks and no imports.
- **`when`** compares text; `os` is `windows`, `macos`, or `linux`, and `arch` is `x86_64` or `aarch64`. Comparing them with anything else is an error, as is an unknown setting, also in a `when` or a profile that does not apply.
- **`profile`:** the settings of the profile that a build chooses apply after everything else.
- **`env`** is the value of an environment variable. Without `??`, one that is not set is an error.

**The settings** are those of §24.1 with the same defaults, and names that start with a lowercase letter: `Build.DebugSymbols` is `build.debugSymbols`. Choices are lowercase: `debug`, `release`, `native`, `global`, `project`, `executable`, `library`. A dependency is `dependencies.<name>`, with a version as text, `path(...)`, or `git(...)`; unlike other settings, it cannot be set twice.

**The fixed part** is `project`, `dependencies`, `source`, and `output.type`. Den, and projects that depend on this one, read it without evaluating the rest. It can use fixed settings, but not `env` or `let`, and it cannot be in a `when`, a profile, or an included file.

**Tasks** have these settings, and `run` with Lynx code:

| Setting | Meaning |
|---|---|
| `description` | What the task does, for lists of tasks |
| `before = build` | Runs the task in every build, before the compiler |
| `after = [name, ...]` | The tasks to finish first, without quotes; `build` is the project's own build |
| `inputs`, `outputs` | Files relative to the project: the task is skipped while no input has changed and every output exists |

A task needs `run` or `after`, and cannot be called `build`. Tasks that wait for each other are an error. A task fails when its code throws, when an input does not exist, or when an output is missing afterwards; then what comes after it does not run.

The code of `run` is the body of a function without a result. It sees what the file imports, and the `let` names as `final` variables: text is a `string`, a number an `integer` (or a `long` when it is larger), a list a `string[]`. Imports come before every `let` and task, and names that start with `__` are Den's. Tasks run in the project's directory.

## 25. Storage, Den, and project layout

Storage modes, Den commands, and caching are described in [Architecture.md](Architecture.md). A typical project:

```text
MyApplication/
├── .lynx/                 # Optional project-local storage
├── src/
│   ├── main.lynx
│   └── models/
│       └── player.lynx
├── project.lynxb          # The project file (§24.3)
└── lynx.lock              # Resolved dependency lock information
```

An older project has `lynx.yaml` or `lynx.build.lynx` instead of `project.lynxb`.

**Den's own settings** belong to a user, not to a project. `den config` lists them, `den config <name>` prints one, `den config <name> <value>` changes it, and `den config <name> --unset` goes back to the default. They are in `config.lynxb` in Den's directory (`~/.lynx`, or `LYNX_HOME`), as lines such as `color = never`.

| Setting | Meaning | Default | What comes first |
|---|---|---|---|
| `color` | `auto`, `always`, or `never` color output | `auto` | `--color` |
| `registry` | Where packages come from and are published to: an `https://` address, or a directory as `file://` | `https://den.lynxlang.dev/registry` | `LYNX_REGISTRY` |

## 26. Open decisions

These must be designed before the specification is stable:

- Unsafe code, pointer types, manual allocation, and pinning.
- FFI and ABI guarantees beyond §23.
- Mutating struct methods and `ref` parameters.
- Enums with data, sealed types, and full pattern matching.
- Generic variance and specialization.
- Operator overloading.
- String interpolation and multi-line strings.
- Unicode identifiers.
- Default parameters, named arguments, and varargs.
- Nested classes, inner classes, and local functions.
- Method references and structural function types.
- Properties (get/set accessors).
- Extension methods.
- Labeled `break` and `continue`.
- How a block arm of a switch expression produces its value (Java's `yield`, or the block's last expression).
- Whether constructors may call overridable methods, which can observe a subclass's fields before they are initialized (§11.3). A class-typed field read that way has no value yet.
- Threads, the data-race memory model, task cancellation, and structured concurrency.
- Weak references and finalization.
- Reflection and `RUNTIME` annotation retention.
