// The Testing view: a Den project's @Test functions, run with `den test`.

const path = require("path");
const { spawn } = require("child_process");
const vscode = require("vscode");
const { parseDifference, parseResults, parseTests } = require("./den");

/** Shows the tests of every Den project in the workspace. `den` gives Den's command. */
function createTesting({ den, output, run }) {
  const controller = vscode.tests.createTestController("lynx", "Lynx");
  const watcher = vscode.workspace.createFileSystemWatcher("**/*.{lynx,lynxb,yaml}");
  let timer;

  async function discover() {
    const files = await vscode.workspace.findFiles("**/{project.lynxb,lynx.yaml}", "**/{node_modules,.lynx,build,target}/**", 100);
    const found = [];
    for (const file of files) {
      const project = path.dirname(file.fsPath);
      let tests;
      try {
        tests = parseTests(await run(den(), ["test", "--list", "--color=never"], project));
      } catch (error) {
        // Errors in the program are in the editor already, and Den before 0.1.1 has no --list.
        output.appendLine(`No tests from ${project}: ${(error.output || error.message).trim().split("\n")[0]}`);
        const known = controller.items.get(project);
        if (known) found.push(known);
        continue;
      }
      if (tests.length === 0) continue;
      const root = controller.createTestItem(project, path.basename(project), file);
      for (const test of tests) {
        const item = controller.createTestItem(`${project}\n${test.name}`, test.name, vscode.Uri.file(test.file));
        item.range = new vscode.Range(test.line - 1, 0, test.line - 1, 0);
        root.children.add(item);
      }
      found.push(root);
    }
    controller.items.replace(found);
  }
  const later = () => {
    clearTimeout(timer);
    timer = setTimeout(discover, 800);
  };

  /** Runs `den test` in a project, for all of its tests or the one called `name`. */
  function runProject(testRun, token, root, items, name) {
    return new Promise((resolve) => {
      const child = spawn(den(), ["test", ...(name ? [name] : []), "--color=never"], { cwd: root.id });
      let text = "";
      const take = (data) => {
        text += data;
        testRun.appendOutput(String(data).replace(/\r?\n/g, "\r\n"));
      };
      child.stdout.on("data", take);
      child.stderr.on("data", take);
      const stop = token.onCancellationRequested(() => child.kill());
      child.on("error", (error) => take(`${error.message}\n`));
      child.on("close", () => {
        stop.dispose();
        const results = parseResults(text);
        for (const item of items) {
          const result = results.get(item.label);
          if (result === null) testRun.passed(item);
          else if (result !== undefined) testRun.failed(item, message(item, result));
          else if (token.isCancellationRequested) testRun.skipped(item);
          else testRun.errored(item, new vscode.TestMessage(text.trim() || "den test gave no result"));
        }
        resolve();
      });
    });
  }

  function message(item, text) {
    const sides = parseDifference(text);
    const shown = sides
      ? vscode.TestMessage.diff("The values differ", sides.expected, sides.actual)
      : new vscode.TestMessage(text);
    shown.location = new vscode.Location(item.uri, item.range);
    return shown;
  }

  async function start(request, token) {
    await vscode.workspace.saveAll(false);
    const testRun = controller.createTestRun(request);
    const excluded = new Set(request.exclude || []);
    const wanted = new Map();
    const add = (root, item) => {
      if (excluded.has(item) || excluded.has(root)) return;
      if (!wanted.has(root)) wanted.set(root, new Set());
      wanted.get(root).add(item);
    };
    const all = (root) => root.children.forEach((item) => add(root, item));
    if (request.include) request.include.forEach((item) => (item.parent ? add(item.parent, item) : all(item)));
    else controller.items.forEach(all);
    for (const [root, chosen] of wanted) {
      if (token.isCancellationRequested) break;
      const items = [...chosen];
      items.forEach((item) => testRun.started(item));
      // One build for all, unless only some were asked for.
      if (items.length === root.children.size) await runProject(testRun, token, root, items);
      else for (const item of items) await runProject(testRun, token, root, [item], item.label);
    }
    testRun.end();
  }

  controller.createRunProfile("Run", vscode.TestRunProfileKind.Run, start, true);
  controller.resolveHandler = (item) => (item ? undefined : discover());
  controller.refreshHandler = discover;

  /** Runs the test called `name` that is declared in `file`. */
  async function runNamed(file, name) {
    const find = () => {
      let found;
      controller.items.forEach((root) =>
        root.children.forEach((item) => {
          if (item.label === name && item.uri.fsPath.toLowerCase() === file.toLowerCase()) found = item;
        })
      );
      return found;
    };
    let item = find();
    if (!item) {
      await discover();
      item = find();
    }
    if (!item) {
      vscode.window.showErrorMessage(`Lynx: ${name} cannot run on its own. Tests run in Den projects, so there needs to be a project.lynxb or lynx.yaml above the file.`);
      return;
    }
    const source = new vscode.CancellationTokenSource();
    await start(new vscode.TestRunRequest([item]), source.token);
  }

  discover();
  return {
    runNamed,
    discover,
    controller,
    subscriptions: [
      controller,
      watcher,
      watcher.onDidChange(later),
      watcher.onDidCreate(later),
      watcher.onDidDelete(later),
      { dispose: () => clearTimeout(timer) },
    ],
  };
}

module.exports = { createTesting };
