# Lynx Language Support

Support for [Lynx](https://lynxlang.dev), the null-safe language that compiles to native code. This is the extension from the Lynx project, [thelynxden/lynx](https://github.com/thelynxden/lynx).


- **Highlighting** of `.lynx` files.
- **Language features** from `lynx-lsp`, the Lynx language server:
  - errors as you type, with quick fixes that add a missing import;
  - hover with types and documentation; go to definition and type definition;
  - completion of members, names, module exports inside `import { }`, and module paths, with auto-import from the standard library;
  - signature help, references, highlights, and rename;
  - the outline, workspace symbol search, folding, semantic highlighting, and type hints for `var`;
  - formatting (`lynxc fmt`).
- **Running and debugging** programs: the Run and Debug buttons in the editor's title bar, or F5. Breakpoints, stepping, the call stack, and variables work on Lynx source lines.

## Requirements

- Lynx itself: [download it](https://lynxlang.dev/download). The installers put `lynxc`, `den`, and `lynx-lsp` on the `PATH`, where the extension looks for them; the settings below name other places. Restart VS Code after you install Lynx.
- For debugging, one of these extensions: [CodeLLDB](https://marketplace.visualstudio.com/items?itemName=vadimcn.vscode-lldb), or Microsoft's [C/C++](https://marketplace.visualstudio.com/items?itemName=ms-vscode.cpptools).

## How debugging works

A Lynx program is a native executable. To debug one, the extension builds it in debug mode with the LLVM backend (`lynxc build --backend llvm`), whose debug information maps the machine code to Lynx source lines and variables: DWARF, or CodeView in a PDB file on Windows. It then starts the native debugger on it. In a Den project (a `lynx.yaml` above the file), it debugs the project's program, with the packages from `den metadata`. The executables go into the extension's storage, not into your project.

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
| `lynx.debugger` | `auto` | `auto` (CodeLLDB if installed, else C/C++), `lldb`, `cppvsdbg` (Windows), or `cppdbg` (Linux, macOS) |

## Developing the extension

Open the repository in VS Code; `.vscode/` has what you need:

- **Run Lynx Extension** (F5): builds `lynxc`, `lynx-lsp`, and `den` into `target/debug` and installs the extension's npm dependencies (the `lynx: prepare extension` task), then opens a second VS Code window, the Extension Development Host, on `editors/vscode/sample` with this extension. That window finds the freshly built tools first on its `PATH`, so it tests your current code. Breakpoints in `extension.js` and `debug.js` work in the first window. The sample has a single-file program (`hello.lynx`) and a Den project (`app`), each with a launch configuration for the Lynx debugger.
- **Extension Integration Tests**: the same window, running `test/integration/index.js`: diagnostics, hover, go to definition, completion, and formatting through VS Code's own API. `npm run test:integration` runs them from a terminal, in a VS Code it downloads; CI runs them too.
- **Test Lynx Extension** and **Test Lynx Grammar**: the unit tests of the debug runner and the grammar snapshots, under the Node debugger. `npm test` runs both.
- **Attach to lynx-lsp** (CodeLLDB): debug the language server's Rust code while the Extension Development Host uses it.

To debug Lynx programs in the Extension Development Host, install CodeLLDB (or C/C++) in it: the launch configuration does not disable other extensions.
