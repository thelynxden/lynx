# Lynxlang Den Tools

Support for [Lynx](https://lynxlang.dev), the null-safe language that compiles to native code. This is the extension from the Lynx project, [thelynxden/lynx](https://github.com/thelynxden/lynx).


- **Errors as you type**, with quick fixes: import a name, correct its spelling, handle null, add missing cases and methods.
- **Completion** of members, names, struct fields, annotations, and methods to override, with automatic imports from the standard library, your packages, and your other files.
- **Navigation**: definitions, implementations, references, call and type hierarchies, and the uses of each declaration above it.
- **Rename** in the whole project, with overriding methods.
- **Tests** in the Testing view, and a link to run each one.
- **Running and debugging**: links above `main`, buttons in the title bar, or F5. Breakpoints, stepping, the call stack, and variables work on Lynx source lines.
- **Den**: create a project, add a package, and run `den build` and other commands as tasks, with clickable errors. `project.lynxb` has colors, errors while you type, suggestions, formatting, and "Run task" above each task (with Lynx 0.1.4 or newer). The older `lynx.yaml` is checked and completed if you have the [YAML extension](https://marketplace.visualstudio.com/items?itemName=redhat.vscode-yaml).
- **Highlighting**, formatting, snippets, folding, and hints for types and parameters.

## Referenceable Lynx

Go to definition (F12) on something from a package or the standard library opens a `.r.lynx` file: what the module offers, with its documentation, but without its code. Everything works in it as in your own files. **Go to Implementations** (Ctrl+F12, Cmd+F12 on macOS), or the button in its title bar, opens the source. To always see the source, turn off `lynx.referenceFiles`.

## Requirements

- Lynx itself: [download it](https://lynxlang.dev/download). The installers put `lynxc`, `den`, and `lynx-lsp` on the `PATH`, where the extension looks for them; the settings below name other places. Restart VS Code after you install Lynx. Lynx 0.1.1 or newer has everything above; with 0.1.0, the Testing view, Referenceable Lynx, and most fixes are missing.
- For debugging, one of these extensions: [CodeLLDB](https://marketplace.visualstudio.com/items?itemName=vadimcn.vscode-lldb), or Microsoft's [C/C++](https://marketplace.visualstudio.com/items?itemName=ms-vscode.cpptools).

## How debugging works

A Lynx program is a native executable. To debug one, the extension builds it in debug mode with the LLVM backend (`lynxc build --backend llvm`), whose debug information maps the machine code to Lynx source lines and variables: DWARF, or CodeView in a PDB file on Windows. It then starts the native debugger on it. In a Den project (a `project.lynxb` or `lynx.yaml` above the file), it debugs the project's program, with the packages from `den metadata`. The executables go into the extension's storage, not into your project.

A `launch.json` configuration:

```json
{
  "type": "lynx",
  "request": "launch",
  "name": "Debug Lynx program",
  "program": "${file}",
  "args": [],
  "cwd": "${workspaceFolder}",
  "env": {},
  "stopOnEntry": false
}
```

## Settings

| Setting | Default | What it is |
|---|---|---|
| `lynx.server.path` | `lynx-lsp` from the `PATH` | The language server |
| `lynx.lynxc.path` | `lynxc` from the `PATH` | The compiler, for running and debugging |
| `lynx.den.path` | `den` from the `PATH` | Den, for projects |
| `lynx.referenceFiles` | on | Show packages and the standard library as Referenceable Lynx |
| `lynx.codeLens` | on | Uses, run, debug, and test links above declarations |
| `lynx.typeHints`, `lynx.parameterHints` | on | Hints in the code |
| `lynx.debugger` | `auto` | `auto` (CodeLLDB if installed, else C/C++), `lldb`, `cppvsdbg` (Windows), or `cppdbg` (Linux, macOS) |

## Developing the extension

Open the repository in VS Code; `.vscode/` has what you need:

- **Run Lynx Extension** (F5): builds `lynxc`, `lynx-lsp`, and `den` into `target/debug` and installs the extension's npm dependencies (the `lynx: prepare extension` task), then opens a second VS Code window, the Extension Development Host, on `editors/vscode/sample` with this extension. That window finds the freshly built tools first on its `PATH`, so it tests your current code. Breakpoints in `extension.js` and `debug.js` work in the first window. The sample has a single-file program (`hello.lynx`) and a Den project (`app`), each with a launch configuration for the Lynx debugger.
- **Extension Integration Tests**: the same window, running `test/integration/index.js`: diagnostics, hover, go to definition, completion, and formatting through VS Code's own API. `npm run test:integration` runs them from a terminal, in a VS Code it downloads; CI runs them too.
- **Test Lynx Extension** and **Test Lynx Grammar**: the unit tests of the debug runner and the grammar snapshots, under the Node debugger. `npm test` runs both.
- **Attach to lynx-lsp** (CodeLLDB): debug the language server's Rust code while the Extension Development Host uses it.

To debug Lynx programs in the Extension Development Host, install CodeLLDB (or C/C++) in it: the launch configuration does not disable other extensions.
