# Changelog

## 0.3.0

For Lynx 0.1.4.

- `project.lynxb` has colors, errors while typing, suggestions with the versions of packages, formatting, and "Run task" above each task. This needs Lynx 0.1.4.
- Projects with `project.lynxb` are recognized, for tests, debugging, and Den's tasks.

## 0.2.1

- Completing a call shows its parameters.

With Lynx 0.1.2, completion is new:

- It offers namespaces (`import * as shapes`), type parameters, members used without `this`, and what annotation processors generate.
- It knows where the cursor is: types after `new` and in parameters, `case` constants that are not handled yet, `extends` and `implements` in a class's header, and nothing in strings, comments, and new names.
- What fits the expected type comes first, then the nearest names.
- `value.` on something that can be null completes with `?.`, and calls get their parentheses.
- Private members and variables of blocks that ended are no longer offered, and generic types show their real type arguments.

## 0.2.0

For Lynx 0.1.1. With Lynx 0.1.0, the parts that come from the language server are missing.

- Referenceable Lynx: go to definition shows packages and the standard library as `.r.lynx` files, with what they offer but not their code.
- References and rename cover the whole project, not only the files that the open one imports.
- Go to implementation, call and type hierarchies, links on imports, and the number of uses above declarations.
- Quick fixes for misspelled names, null, missing cases, missing methods, and `@Override`; refactorings; organizing imports.
- Completion of struct fields, annotations, documentation tags, and methods to override, and automatic imports from packages and your own files.
- Tests in the Testing view, Den's commands as tasks, and commands to create a project and add a package.
- Snippets, checking of `lynx.yaml`, and a getting-started guide.
- Fixed: looking at a package's source could make Den refuse the package.
- Fixed: the language server could stop on characters such as `é`.

## 0.1.0

The first release, for Lynx 0.1.0: highlighting, language features from `lynx-lsp`, formatting, and running and debugging programs.
