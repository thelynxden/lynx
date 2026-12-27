# Changelog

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
