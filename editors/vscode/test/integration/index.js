// Runs inside VS Code (run.js, or the "Extension Integration Tests" launch configuration):
// the extension and its language server, on the sample folder, through VS Code's own API.

const assert = require("assert");
const path = require("path");
const vscode = require("vscode");

const sample = path.resolve(__dirname, "..", "..", "sample");

/** Polls `check` until it returns something truthy; fails with `what` after a minute. */
async function waitFor(what, check) {
  const deadline = Date.now() + 60000;
  for (;;) {
    const value = await check();
    if (value) return value;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
}

async function open(file) {
  const document = await vscode.workspace.openTextDocument(path.join(sample, file));
  await vscode.window.showTextDocument(document);
  return document;
}

async function untitled(content) {
  const document = await vscode.workspace.openTextDocument({ language: "lynx", content });
  await vscode.window.showTextDocument(document);
  return document;
}

/** The position of the first `text` in `document`, plus `offset` characters. */
function at(document, text, offset = 0) {
  const index = document.getText().indexOf(text);
  assert.notStrictEqual(index, -1, `no ${JSON.stringify(text)} in ${document.uri}`);
  return document.positionAt(index + offset);
}

function label(item) {
  return typeof item.label === "string" ? item.label : item.label.label;
}

function hoverText(hovers) {
  return (hovers || [])
    .flatMap((hover) => hover.contents)
    .map((content) => (typeof content === "string" ? content : content.value))
    .join("\n");
}

const tests = {
  async "the extension activates for .lynx files"() {
    const document = await open("hello.lynx");
    assert.strictEqual(document.languageId, "lynx");
    const extension = vscode.extensions.getExtension("thelynxden.lynxlang");
    assert.ok(extension, "the extension is installed");
    await waitFor("the extension to activate", () => extension.isActive);
  },

  async "build files have errors, suggestions, formatting, and tasks"() {
    const document = await open(path.join("tasks", "project.lynxb"));
    assert.strictEqual(document.languageId, "lynxb");
    const editor = vscode.window.activeTextEditor;
    const original = document.getText();
    const lenses = await waitFor("the task's lens", async () => {
      const found = await vscode.commands.executeCommand("vscode.executeCodeLensProvider", document.uri);
      return found && found.length > 0 && found;
    });
    assert.strictEqual(lenses[0].range.start.line, at(document, "task greet").line);
    assert.strictEqual(lenses[0].command.command, "lynx.runTask");
    assert.deepStrictEqual(vscode.languages.getDiagnostics(document.uri), []);

    // An unknown setting is an error at its place while typing, and goes away again.
    const end = document.positionAt(original.length);
    await editor.edit((edit) => edit.insert(end, "\ncompiler.optimise  =  release\n"));
    const [problem] = await waitFor("an error in the build file", () => {
      const found = vscode.languages.getDiagnostics(document.uri);
      return found.length > 0 && found;
    });
    assert.match(problem.message, /unknown setting `compiler.optimise`/);
    assert.strictEqual(document.getText(problem.range), "compiler.optimise");

    const suggested = await vscode.commands.executeCommand("vscode.executeCompletionItemProvider", document.uri, at(document, "compiler.optimise", "compiler.".length));
    const labels = suggested.items.map(label);
    assert.ok(labels.includes("optimization") && labels.includes("output"), labels.join(" "));

    await editor.edit((edit) => edit.replace(new vscode.Range(at(document, "optimise"), at(document, "optimise", 8)), "optimization"));
    const edits = await vscode.commands.executeCommand("vscode.executeFormatDocumentProvider", document.uri, { tabSize: 4, insertSpaces: true });
    const change = new vscode.WorkspaceEdit();
    change.set(document.uri, edits);
    await vscode.workspace.applyEdit(change);
    assert.ok(document.getText().endsWith("\ncompiler.optimization = release\n"), document.getText().slice(-60));
    await waitFor("the error to go away", () => vscode.languages.getDiagnostics(document.uri).length === 0);
    await vscode.commands.executeCommand("workbench.action.files.revert");

    // The lens runs the task.
    const ended = new Promise((resolve) => {
      const listener = vscode.tasks.onDidEndTaskProcess((event) => {
        if (event.execution.task.name !== "task greet") return;
        listener.dispose();
        resolve(event.exitCode);
      });
    });
    await vscode.commands.executeCommand("lynx.runTask", ...lenses[0].command.arguments);
    assert.strictEqual(await ended, 0);
    const written = await vscode.workspace.fs.readFile(vscode.Uri.file(path.join(sample, "tasks", "out", "greeting.txt")));
    assert.strictEqual(Buffer.from(written).toString(), "Hello from a task");
  },

  async "the language server reports errors as you type"() {
    const document = await untitled("void main()\n{\n    integer x = true;\n}\n");
    const diagnostics = await waitFor("a diagnostic", () => {
      const found = vscode.languages.getDiagnostics(document.uri);
      return found.length > 0 && found;
    });
    // The code links to its page in the documentation.
    assert.strictEqual(diagnostics[0].code.value, "E0103");
    assert.strictEqual(diagnostics[0].code.target.toString(), "https://docs.lynxlang.dev/E0103");
    assert.strictEqual(diagnostics[0].range.start.line, 2);
  },

  async "hovers show types"() {
    const document = await open("hello.lynx");
    const text = await waitFor("a hover", async () =>
      hoverText(
        await vscode.commands.executeCommand(
          "vscode.executeHoverProvider",
          document.uri,
          at(document, "total = 0", 1)
        )
      )
    );
    assert.match(text, /integer total/);
  },

  async "hovers show LynxDoc documentation"() {
    const document = await open("hello.lynx");
    const text = await waitFor("a documented hover", async () =>
      hoverText(
        await vscode.commands.executeCommand(
          "vscode.executeHoverProvider",
          document.uri,
          at(document, "sum(numbers)", 1)
        )
      )
    );
    assert.match(text, /Adds up numbers/);
    assert.match(text, /numbers.*the numbers to add/);
  },

  async "go to definition follows imports"() {
    const document = await open(path.join("app", "src", "main.lynx"));
    const locations = await waitFor("a definition", async () => {
      const found = await vscode.commands.executeCommand(
        "vscode.executeDefinitionProvider",
        document.uri,
        at(document, "greet(name)", 1)
      );
      return found && found.length > 0 && found;
    });
    const target = locations[0].uri || locations[0].targetUri;
    assert.match(target.fsPath, /greeting\.lynx$/);
  },

  async "completion lists a struct's fields"() {
    const document = await untitled(
      "struct Point\n{\n    integer x;\n    integer y;\n}\n\nvoid main()\n{\n    Point p = Point { x: 1, y: 2 };\n    p.\n}\n"
    );
    const labels = await waitFor("completions", async () => {
      const list = await vscode.commands.executeCommand(
        "vscode.executeCompletionItemProvider",
        document.uri,
        at(document, "p.\n", 2)
      );
      const found = list.items.map((item) => (typeof item.label === "string" ? item.label : item.label.label));
      return found.includes("x") && found;
    });
    assert.ok(labels.includes("y"), labels.join(", "));
  },

  async "formatting uses lynxc fmt's rules"() {
    const document = await untitled("void main(){print(1);}\n");
    const edits = await waitFor("formatting edits", async () => {
      const found = await vscode.commands.executeCommand(
        "vscode.executeFormatDocumentProvider",
        document.uri,
        { tabSize: 4, insertSpaces: true }
      );
      return found && found.length > 0 && found;
    });
    const edit = new vscode.WorkspaceEdit();
    edit.set(document.uri, edits);
    await vscode.workspace.applyEdit(edit);
    assert.strictEqual(document.getText(), "void main()\n{\n    print(1);\n}\n");
  },

  async "completion inside import braces lists what the module exports"() {
    const document = await untitled('import {  } from "lynx:collections";\n\nvoid main()\n{\n}\n');
    const labels = await waitFor("import completions", async () => {
      const list = await vscode.commands.executeCommand(
        "vscode.executeCompletionItemProvider",
        document.uri,
        at(document, "{  }", 2)
      );
      // Snippets are everywhere.
      const found = list.items.filter((i) => i.kind !== vscode.CompletionItemKind.Snippet).map(label);
      return found.includes("List") && found;
    });
    for (const name of ["Map", "Set", "sort"]) assert.ok(labels.includes(name), labels.join(", "));
    assert.ok(!labels.includes("main"), "only the module's exports");
  },

  async "completion in an import's string lists the modules"() {
    const document = await untitled('import { List } from "lynx:";\n\nvoid main()\n{\n}\n');
    const labels = await waitFor("module completions", async () => {
      const list = await vscode.commands.executeCommand(
        "vscode.executeCompletionItemProvider",
        document.uri,
        at(document, 'lynx:"', 5)
      );
      const found = list.items.map(label);
      return found.includes("lynx:collections") && found;
    });
    assert.ok(labels.includes("lynx:math"), labels.join(", "));
  },

  async "completing a standard-library name adds its import"() {
    const document = await untitled("void main()\n{\n    Lis\n}\n");
    const item = await waitFor("an auto-import", async () => {
      const list = await vscode.commands.executeCommand(
        "vscode.executeCompletionItemProvider",
        document.uri,
        at(document, "Lis", 3)
      );
      return list.items.find((i) => label(i) === "List");
    });
    const edits = item.additionalTextEdits || [];
    assert.strictEqual(edits.length, 1);
    assert.strictEqual(edits[0].newText, 'import { List } from "lynx:collections";\n\n');
  },

  async "signature help shows the parameters"() {
    const document = await untitled(
      "/**\n * Adds.\n * @param a the first\n * @param b the second\n */\ninteger add(integer a, integer b)\n{\n    return a + b;\n}\n\nvoid main()\n{\n    println(add(1, 2));\n}\n"
    );
    const help = await waitFor("signature help", async () => {
      const found = await vscode.commands.executeCommand(
        "vscode.executeSignatureHelpProvider",
        document.uri,
        at(document, "add(1, 2)", 7)
      );
      return found && found.signatures.length > 0 && found;
    });
    assert.strictEqual(help.signatures[0].label, "integer add(integer a, integer b)");
    assert.strictEqual(help.activeParameter, 1);
  },

  async "references and rename find every use"() {
    const document = await untitled(
      "integer twice(integer n)\n{\n    return n * 2;\n}\n\nvoid main()\n{\n    println(twice(twice(1)));\n}\n"
    );
    const references = await waitFor("references", async () => {
      const found = await vscode.commands.executeCommand(
        "vscode.executeReferenceProvider",
        document.uri,
        at(document, "twice(integer", 1)
      );
      return found && found.length > 0 && found;
    });
    assert.strictEqual(references.length, 3, "the declaration and two calls");
    const edit = await vscode.commands.executeCommand(
      "vscode.executeDocumentRenameProvider",
      document.uri,
      at(document, "twice(integer", 1),
      "doubled"
    );
    assert.strictEqual(edit.get(document.uri).length, 3);
  },

  async "the outline lists declarations and their members"() {
    const document = await open("hello.lynx");
    const symbols = await waitFor("symbols", async () => {
      const found = await vscode.commands.executeCommand("vscode.executeDocumentSymbolProvider", document.uri);
      return found && found.length > 0 && found;
    });
    const names = symbols.map((s) => s.name);
    for (const name of ["Point", "sum", "main"]) assert.ok(names.includes(name), names.join(", "));
    const point = symbols.find((s) => s.name === "Point");
    assert.deepStrictEqual(point.children.map((c) => c.name), ["x", "y"]);
  },

  async "semantic tokens and type hints are provided"() {
    const document = await untitled("void main()\n{\n    var count = 3;\n    println(count);\n}\n");
    const tokens = await waitFor("semantic tokens", async () => {
      const found = await vscode.commands.executeCommand("vscode.provideDocumentSemanticTokens", document.uri);
      return found && found.data.length > 0 && found;
    });
    assert.ok(tokens.data.length >= 10, "at least main, count, println, count");
    const hints = await vscode.commands.executeCommand(
      "vscode.executeInlayHintProvider",
      document.uri,
      new vscode.Range(0, 0, 5, 0)
    );
    const labels = hints.map((h) => (typeof h.label === "string" ? h.label : h.label.map((p) => p.value).join("")));
    assert.deepStrictEqual(labels, [": integer"]);
  },

  async "a quick fix imports an unknown name"() {
    const document = await untitled("void main()\n{\n    Map<string, integer> counts = new Map<string, integer>();\n}\n");
    const diagnostic = await waitFor("an unknown-type error", () =>
      vscode.languages.getDiagnostics(document.uri).find((d) => d.code && d.code.value === "E0119")
    );
    const actions = await vscode.commands.executeCommand(
      "vscode.executeCodeActionProvider",
      document.uri,
      diagnostic.range
    );
    const titles = actions.map((a) => a.title);
    assert.ok(titles.includes('Import `Map` from "lynx:collections"'), titles.join(", "));
  },

  async "go to definition shows the standard library as Referenceable Lynx"() {
    const document = await untitled('import { List } from "lynx:collections";\n\nvoid main()\n{\n    List<string> names = new List<string>();\n    names.add("Ada");\n}\n');
    const position = at(document, "names.add", 7);
    const locations = await waitFor("a definition", async () => {
      const found = await vscode.commands.executeCommand("vscode.executeDefinitionProvider", document.uri, position);
      return found && found.length > 0 && found;
    });
    const target = locations[0].uri || locations[0].targetUri;
    assert.match(target.fsPath, /collections\.r\.lynx$/);
    const shown = await vscode.workspace.openTextDocument(target);
    await vscode.window.showTextDocument(shown);
    assert.strictEqual(shown.languageId, "lynx");
    assert.match(shown.getText(), /public void add\(T item\);/);
    const hover = await waitFor("a hover in it", async () =>
      hoverText(await vscode.commands.executeCommand("vscode.executeHoverProvider", target, at(shown, "void add(T", 6)))
    );
    assert.match(hover, /void List\.add\(T\)/);
    assert.deepStrictEqual(vscode.languages.getDiagnostics(target), []);
    const source = await vscode.commands.executeCommand("vscode.executeImplementationProvider", document.uri, position);
    assert.match((source[0].uri || source[0].targetUri).fsPath, /collections\.lynx$/);
  },

  async "lenses count uses in the whole project"() {
    const document = await open(path.join("app", "src", "greeting.lynx"));
    const lenses = await waitFor("lenses", async () => {
      const found = await vscode.commands.executeCommand("vscode.executeCodeLensProvider", document.uri, 50);
      return found && found.some((lens) => lens.command && / uses?$/.test(lens.command.title)) && found;
    });
    const line = at(document, "greet(").line;
    const uses = lenses.find((lens) => lens.range.start.line === line);
    assert.match(uses.command.title, /^[2-9] uses$/, "main.lynx and greeting_test.lynx use it");
  },

  async "the Testing view finds and runs tests"() {
    const { testing } = vscode.extensions.getExtension("thelynxden.lynxlang").exports;
    const file = path.join(sample, "app", "src", "greeting_test.lynx");
    const item = await waitFor("a test", async () => {
      let found;
      testing.controller.items.forEach((root) => root.children.forEach((test) => {
        if (test.label === "greetsByName") found = test;
      }));
      return found;
    });
    assert.strictEqual(item.uri.fsPath.toLowerCase(), file.toLowerCase());
    assert.strictEqual(item.range.start.line, 4);
    await testing.runNamed(file, "greetsByName");
  },

  async "Den's commands are tasks"() {
    const tasks = await vscode.tasks.fetchTasks({ type: "den" });
    assert.ok(tasks.some((task) => task.name === "build (app)"), tasks.map((task) => task.name).join(", "));
    const task = tasks.find((found) => found.name === "test (app)");
    const code = await new Promise((resolve) => {
      const done = vscode.tasks.onDidEndTaskProcess((event) => {
        if (event.execution.task.name === task.name) {
          done.dispose();
          resolve(event.exitCode);
        }
      });
      vscode.tasks.executeTask(task);
    });
    assert.strictEqual(code, 0);
  },

  async "run and debug commands and the lynx debugger are there"() {
    const commands = await vscode.commands.getCommands(true);
    assert.ok(commands.includes("lynx.runFile"));
    assert.ok(commands.includes("lynx.debugFile"));
    const debuggers = vscode.extensions.getExtension("thelynxden.lynxlang").packageJSON.contributes.debuggers;
    assert.strictEqual(debuggers[0].type, "lynx");
  },
};

async function run() {
  const failures = [];
  for (const [name, test] of Object.entries(tests)) {
    try {
      await test();
      console.log(`ok: ${name}`);
    } catch (error) {
      console.log(`FAILED: ${name}\n${error.stack || error}`);
      failures.push(name);
    }
  }
  await vscode.commands.executeCommand("workbench.action.closeAllEditors");
  if (failures.length > 0) {
    throw new Error(`${failures.length} of ${Object.keys(tests).length} tests failed: ${failures.join("; ")}`);
  }
  console.log(`${Object.keys(tests).length} integration tests passed`);
}

module.exports = { run };
