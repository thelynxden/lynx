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
    const extension = vscode.extensions.getExtension("thelynxden.lynx");
    assert.ok(extension, "the extension is installed");
    await waitFor("the extension to activate", () => extension.isActive);
  },

  async "the language server reports errors as you type"() {
    const document = await untitled("void main()\n{\n    integer x = true;\n}\n");
    const diagnostics = await waitFor("a diagnostic", () => {
      const found = vscode.languages.getDiagnostics(document.uri);
      return found.length > 0 && found;
    });
    assert.strictEqual(diagnostics[0].code, "E0103");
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

  async "run and debug commands and the lynx debugger are there"() {
    const commands = await vscode.commands.getCommands(true);
    assert.ok(commands.includes("lynx.runFile"));
    assert.ok(commands.includes("lynx.debugFile"));
    const debuggers = vscode.extensions.getExtension("thelynxden.lynx").packageJSON.contributes.debuggers;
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
