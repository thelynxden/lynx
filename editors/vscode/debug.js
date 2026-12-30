// The Lynx debug runner's decisions, without VS Code, so tests can check them.
//
// A `lynx` launch configuration names a .lynx file. Debugging it means: build it in debug
// mode with the LLVM backend (whose debug information maps machine code to Lynx source
// lines and variables: DWARF, or CodeView in a PDB on Windows), then debug the executable
// with a native debugger extension: CodeLLDB, or Microsoft's C/C++ extension.

const path = require("path");

const CODELLDB = "vadimcn.vscode-lldb";
const CPPTOOLS = "ms-vscode.cpptools";

/** The files that make a directory a Den project. */
const PROJECT_FILES = ["project.lynxb", "lynx.yaml"];

/** The Den project (the nearest directory with one of them) that `file` is in, or null. */
function findProject(file, exists) {
  let dir = path.dirname(path.resolve(file));
  for (;;) {
    if (PROJECT_FILES.some((name) => exists(path.join(dir, name)))) return dir;
    const parent = path.dirname(dir);
    if (parent === dir) return null;
    dir = parent;
  }
}

/** The executable a debug build writes, in `outDir`. */
function executablePath(outDir, name, platform) {
  return path.join(outDir, platform === "win32" ? `${name}.exe` : name);
}

/** A build plan for `lynxc build --plan`, from `den metadata`'s output. */
function buildPlan(metadata, output) {
  return {
    version: 1,
    entry: metadata.entry,
    output,
    mode: "debug",
    packages: metadata.packages || {},
  };
}

/**
 * The lynxc command line of a debug build: a project's plan, or a single file. The plan
 * fixes the mode (debug); the LLVM backend is what writes Lynx debug information.
 */
function buildArgs({ program, output, planFile }) {
  const input = planFile ? ["--plan", planFile] : [program, "--output", output];
  return ["build", ...input, "--backend", "llvm", "--message-format", "human", "--color", "never"];
}

/**
 * Which native debugger to use: the `lynx.debugger` setting, or with "auto" CodeLLDB if it
 * is installed, else the C/C++ extension (its Windows debugger on Windows). Null when the
 * one needed is not installed.
 */
function chooseDebugger(setting, installed, platform) {
  const cpp = platform === "win32" ? "cppvsdbg" : "cppdbg";
  switch (setting) {
    case "lldb":
      return installed.has(CODELLDB) ? "lldb" : null;
    case "cppvsdbg":
    case "cppdbg":
      return installed.has(CPPTOOLS) ? setting : null;
    default:
      if (installed.has(CODELLDB)) return "lldb";
      if (installed.has(CPPTOOLS)) return cpp;
      return null;
  }
}

/** The launch configuration of the native debugger `kind` for a built program. */
function nativeConfiguration(kind, { name, program, args, cwd, env, stopOnEntry, platform }) {
  args = args || [];
  env = env || {};
  switch (kind) {
    case "lldb":
      return { type: "lldb", request: "launch", name, program, args, cwd, env, stopOnEntry: !!stopOnEntry };
    case "cppvsdbg":
      return {
        type: "cppvsdbg",
        request: "launch",
        name,
        program,
        args,
        cwd,
        environment: Object.entries(env).map(([n, value]) => ({ name: n, value })),
        stopAtEntry: !!stopOnEntry,
        console: "integratedTerminal",
      };
    case "cppdbg":
      return {
        type: "cppdbg",
        request: "launch",
        name,
        program,
        args,
        cwd,
        environment: Object.entries(env).map(([n, value]) => ({ name: n, value })),
        stopAtEntry: !!stopOnEntry,
        externalConsole: false,
        MIMode: platform === "darwin" ? "lldb" : "gdb",
      };
    default:
      throw new Error(`unknown debugger ${kind}`);
  }
}

/**
 * The program and arguments that run a .lynx file without debugging: `den run` in its
 * project, else `lynxc run`. A terminal runs them directly, without a shell to quote for.
 */
function runCommand({ program, project, lynxc, den, args }) {
  const extra = args && args.length > 0 ? ["--", ...args] : [];
  if (project) return { command: den, args: ["run", ...extra] };
  return { command: lynxc, args: ["run", program, ...extra] };
}

module.exports = {
  CODELLDB,
  CPPTOOLS,
  findProject,
  executablePath,
  buildPlan,
  buildArgs,
  chooseDebugger,
  nativeConfiguration,
  runCommand,
};
