# Lynx examples

These examples demonstrate the proposed Lynx syntax and ecosystem described in [Specification.md](../Specification.md).

| File | Topic |
|---|---|
| `01-hello-world.lynx` | Top-level `main` entry point |
| `02-variables-and-types.lynx` | Built-in types, `final`, `var`, nullable types, `as` |
| `03-functions.lynx` | Type-first function declarations |
| `04-classes.lynx` | Classes, constructors, and methods |
| `05-interfaces-and-lambdas.lynx` | Functional interfaces and closures |
| `06-structs.lynx` | Struct literals, defaults, and value semantics |
| `07-generics.lynx` | Generic classes and constrained generic functions |
| `08-imports.lynx` | Import forms |
| `09-exports.lynx` | Named exports and re-exports |
| `10-error-handling.lynx` | `try`, `catch`, `finally`, `throw`, try-with-resources |
| `11-async-await.lynx` | Asynchronous functions |
| `12-build-yaml.yaml` | Declarative project configuration |
| `13-build-script.lynx` | Programmatic build configuration |
| `14-build-task-interface.lynx` | Functional vs. multi-method interfaces |
| `15-control-flow.lynx` | `if`, loops, `break`, `continue`, conditional expressions |
| `16-null-safety.lynx` | `T?`, `?.`, `??`, narrowing, `!!` |
| `17-inheritance.lynx` | Abstract classes, `extends`, `super`, `is`, `as` |
| `18-enums-and-switch.lynx` | Enums, switch statements and expressions |
| `19-arrays-and-collections.lynx` | Arrays, `List`, and `Map` |
| `20-annotations.lynx` | Using and declaring annotations |
| `21-documentation.lynx` | LynxDoc comments, for `lynxc doc` and editors |

## Important

Lynx is a language design in progress. These files are illustrative examples, not guaranteed to compile with an existing compiler. APIs such as `lynx:http`, `lynx:filesystem`, `lynx:collections`, and the Den build API are proposed interfaces.

`08-imports.lynx` and `09-exports.lynx` refer to modules and packages that do not exist in this directory. Example 16 ends by throwing `NullException` on purpose.
