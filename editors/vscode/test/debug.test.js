// Unit tests of the debug runner's decisions (debug.js), without VS Code.

const test = require("node:test");
const assert = require("node:assert");
const path = require("path");
const debug = require("../debug");

test("a file's project is the nearest directory with a project file", () => {
  const root = path.resolve("/work/app");
  for (const name of ["project.lynxb", "lynx.yaml"]) {
    const exists = (file) => file === path.join(root, name);
    assert.strictEqual(debug.findProject(path.join(root, "src", "main.lynx"), exists), root);
    assert.strictEqual(debug.findProject(path.resolve("/other/main.lynx"), exists), null);
  }
});

test("a single file builds with the LLVM backend, a project from its plan", () => {
  assert.deepStrictEqual(debug.buildArgs({ program: "main.lynx", output: "out/main" }), [
    "build", "main.lynx", "--output", "out/main", "--backend", "llvm",
    "--message-format", "human", "--color", "never",
  ]);
  assert.deepStrictEqual(debug.buildArgs({ program: "main.lynx", output: "x", planFile: "plan.json" }), [
    "build", "--plan", "plan.json", "--backend", "llvm", "--message-format", "human", "--color", "never",
  ]);
});

test("the plan is a debug build of den metadata's entry and packages", () => {
  const metadata = {
    version: 1,
    entry: "/app/src/main.lynx",
    packages: { greeting: { root: "/deps/greeting/src", entry: "main.lynx" } },
  };
  assert.deepStrictEqual(debug.buildPlan(metadata, "/out/app"), {
    version: 1,
    entry: "/app/src/main.lynx",
    output: "/out/app",
    mode: "debug",
    packages: metadata.packages,
  });
  assert.deepStrictEqual(debug.buildPlan({ entry: "e" }, "o").packages, {});
});

test("executables have .exe only on Windows", () => {
  assert.strictEqual(debug.executablePath("out", "app", "win32"), path.join("out", "app.exe"));
  assert.strictEqual(debug.executablePath("out", "app", "linux"), path.join("out", "app"));
});

test("the debugger is CodeLLDB if installed, else the C/C++ extension's", () => {
  const both = new Set([debug.CODELLDB, debug.CPPTOOLS]);
  const cpp = new Set([debug.CPPTOOLS]);
  assert.strictEqual(debug.chooseDebugger("auto", both, "win32"), "lldb");
  assert.strictEqual(debug.chooseDebugger("auto", cpp, "win32"), "cppvsdbg");
  assert.strictEqual(debug.chooseDebugger("auto", cpp, "linux"), "cppdbg");
  assert.strictEqual(debug.chooseDebugger("auto", new Set(), "darwin"), null);
  assert.strictEqual(debug.chooseDebugger("cppvsdbg", both, "win32"), "cppvsdbg");
  assert.strictEqual(debug.chooseDebugger("lldb", cpp, "linux"), null);
});

test("native configurations carry the program, arguments, directory, and environment", () => {
  const options = {
    name: "Debug",
    program: "/out/app",
    args: ["a"],
    cwd: "/app",
    env: { LEVEL: "1" },
    stopOnEntry: true,
    platform: "darwin",
  };
  assert.deepStrictEqual(debug.nativeConfiguration("lldb", options), {
    type: "lldb",
    request: "launch",
    name: "Debug",
    program: "/out/app",
    args: ["a"],
    cwd: "/app",
    env: { LEVEL: "1" },
    stopOnEntry: true,
  });
  const cppdbg = debug.nativeConfiguration("cppdbg", options);
  assert.strictEqual(cppdbg.MIMode, "lldb");
  assert.deepStrictEqual(cppdbg.environment, [{ name: "LEVEL", value: "1" }]);
  assert.strictEqual(cppdbg.stopAtEntry, true);
  const windows = debug.nativeConfiguration("cppvsdbg", { ...options, platform: "win32" });
  assert.strictEqual(windows.type, "cppvsdbg");
  assert.strictEqual(windows.console, "integratedTerminal");
});

test("running uses den in a project and lynxc for a single file", () => {
  assert.deepStrictEqual(debug.runCommand({ project: "/app", den: "den", lynxc: "lynxc" }), {
    command: "den",
    args: ["run"],
  });
  assert.deepStrictEqual(
    debug.runCommand({ program: "C:\\My Code\\main.lynx", lynxc: "lynxc", den: "den", args: ["x y"] }),
    { command: "lynxc", args: ["run", "C:\\My Code\\main.lynx", "--", "x y"] }
  );
});
