# Lynx for Visual Studio Code

Support for the [Lynx](https://github.com/thelynxden/lynx) programming language:

- **Highlighting** of `.lynx` files.
- **Language features** from `lynx-lsp`, the Lynx language server: errors as you type, go to definition, hover types, completion, and formatting (`lynxc fmt`).
- **Running and debugging** programs: the Run and Debug buttons in the editor's title bar, or F5. Breakpoints, stepping, the call stack, and variables work on Lynx source lines.

## Requirements

- The Lynx toolchain (`lynxc`, `den`, and `lynx-lsp`) on the `PATH`, where the Lynx installers put it, or the settings below.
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
