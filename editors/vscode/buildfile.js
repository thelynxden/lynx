// Editing project.lynxb and other .lynxb files: errors, suggestions, formatting, and a way to
// run each task. Den answers all of it (`den editor`), as it is what reads these files.

const path = require("path");
const { execFile } = require("child_process");
const vscode = require("vscode");
const { byteOffset, parseEditor } = require("./den");

const LANGUAGE = "lynxb";
const PROJECT_FILE = "project.lynxb";

/** Editing for build files. `den` gives Den's command. */
function createBuildFiles({ den, output }) {
  const problems = vscode.languages.createDiagnosticCollection("den");
  const lenses = new vscode.EventEmitter();
  /** Timers, the number of the newest check, and the tasks found, by document. */
  const timers = new Map();
  const newest = new Map();
  const tasks = new Map();
  let complained = false;

  /** What `den editor` says about a document's text, or null when it cannot. */
  function ask(document, args, text = document.getText()) {
    return new Promise((resolve) => {
      const file = document.uri.fsPath;
      const child = execFile(den(), ["editor", file, ...args], { cwd: path.dirname(file), maxBuffer: 64 * 1024 * 1024, timeout: 60000 }, (error, stdout, stderr) => {
        try {
          if (error) throw new Error(stderr.trim() || error.message);
          resolve(parseEditor(stdout));
        } catch (failure) {
          // Den before 0.1.4 has no `editor`; saying it once is enough.
          if (!complained) output.appendLine(`No help for ${path.basename(file)}: ${failure.message.split("\n")[0]}`);
          complained = true;
          resolve(null);
        }
      });
      // Den may be missing, or stop before it read everything.
      child.stdin.on("error", () => {});
      child.stdin.end(text);
    });
  }

  function isMain(document) {
    return path.basename(document.uri.fsPath) === PROJECT_FILE;
  }

  /** Shows a document's problems; `code` checks the code of the tasks too, which is slower. */
  async function check(document, code) {
    // A file that others include is no project of its own.
    if (document.languageId !== LANGUAGE || document.uri.scheme !== "file" || !isMain(document)) return;
    const key = document.uri.toString();
    const number = (newest.get(key) || 0) + 1;
    newest.set(key, number);
    const answer = await ask(document, code ? ["--code"] : []);
    if (!answer || newest.get(key) !== number || document.isClosed) return;
    problems.set(document.uri, answer.problems.map((problem) => diagnostic(document, problem)));
    // While there is an error, the lenses stay where they were.
    if (answer.tasks.length > 0 || answer.problems.length === 0) {
      tasks.set(key, answer.tasks);
      lenses.fire();
    }
  }

  function diagnostic(document, problem) {
    const here = path.relative(problem.file, document.uri.fsPath) === "";
    const line = here ? Math.min(problem.line, document.lineCount) - 1 : 0;
    const text = document.lineAt(line).text;
    // Den counts characters; VS Code counts UTF-16 units.
    const start = here ? [...text].slice(0, problem.column - 1).join("").length : 0;
    const word = document.getWordRangeAtPosition(new vscode.Position(line, start), /"[^"]*"?|[\w.-]+/);
    const range = here && word && word.start.character === start ? word : new vscode.Range(line, start, line, here ? start + 1 : text.length);
    const message = here ? problem.message : `${path.basename(problem.file)}:${problem.line}: ${problem.message}`;
    const found = new vscode.Diagnostic(range, message, problem.severity === "warning" ? vscode.DiagnosticSeverity.Warning : vscode.DiagnosticSeverity.Error);
    found.source = "den";
    return found;
  }

  function later(document) {
    const key = document.uri.toString();
    clearTimeout(timers.get(key));
    timers.set(key, setTimeout(() => check(document, false), 250));
  }

  const kinds = {
    setting: vscode.CompletionItemKind.Property,
    block: vscode.CompletionItemKind.Module,
    keyword: vscode.CompletionItemKind.Keyword,
    value: vscode.CompletionItemKind.EnumMember,
    name: vscode.CompletionItemKind.Variable,
    version: vscode.CompletionItemKind.Constant,
  };

  const completion = {
    async provideCompletionItems(document, position) {
      const text = document.getText();
      const answer = await ask(document, ["--complete", String(byteOffset(text, document.offsetAt(position)))], text);
      return ((answer && answer.suggestions) || []).map((suggestion, index) => {
        const item = new vscode.CompletionItem(suggestion.label, kinds[suggestion.kind]);
        item.detail = suggestion.detail;
        if (suggestion.insert) {
          item.insertText = new vscode.SnippetString(suggestion.insert);
          // What comes next has suggestions of its own.
          if (/= \$0$/.test(suggestion.insert)) item.command = { command: "editor.action.triggerSuggest", title: "Suggest" };
        }
        if (suggestion.kind === "version") {
          // The whole version, dots included, and in Den's order: the newest first.
          item.range = document.getWordRangeAtPosition(position, /[\w.+-]+/);
          item.sortText = String(index).padStart(5, "0");
        }
        return item;
      });
    },
  };

  const formatting = {
    async provideDocumentFormattingEdits(document) {
      const text = document.getText();
      const answer = await ask(document, ["--format"], text);
      if (!answer || answer.formatted === undefined || answer.formatted === text) return [];
      return [vscode.TextEdit.replace(new vscode.Range(document.positionAt(0), document.positionAt(text.length)), answer.formatted)];
    },
  };

  const codeLenses = {
    onDidChangeCodeLenses: lenses.event,
    provideCodeLenses(document) {
      return (tasks.get(document.uri.toString()) || [])
        .filter((task) => task.line <= document.lineCount)
        .map((task) => new vscode.CodeLens(new vscode.Range(task.line - 1, 0, task.line - 1, 0), { title: "$(play) Run task", command: "lynx.runTask", arguments: [document.uri.toString(), task.name] }));
    },
  };

  async function runTask(uri, name) {
    const target = vscode.Uri.parse(uri);
    const document = vscode.workspace.textDocuments.find((open) => open.uri.toString() === target.toString());
    if (document) await document.save();
    const folder = vscode.workspace.getWorkspaceFolder(target) || vscode.TaskScope.Workspace;
    const cwd = path.dirname(target.fsPath);
    const task = new vscode.Task({ type: "den", command: "task", args: [name] }, folder, `task ${name}`, "den", new vscode.ProcessExecution(den(), ["task", name], { cwd }), "$den");
    await vscode.tasks.executeTask(task);
  }

  for (const document of vscode.workspace.textDocuments) check(document, true);
  const selector = { scheme: "file", language: LANGUAGE };
  return {
    subscriptions: [
      problems,
      lenses,
      vscode.workspace.onDidOpenTextDocument((document) => check(document, true)),
      vscode.workspace.onDidChangeTextDocument((change) => change.document.languageId === LANGUAGE && later(change.document)),
      vscode.workspace.onDidSaveTextDocument((saved) => {
        clearTimeout(timers.get(saved.uri.toString()));
        if (saved.languageId !== LANGUAGE) return;
        // Saving an included file can change what is wrong in the open projects.
        for (const document of isMain(saved) ? [saved] : vscode.workspace.textDocuments) check(document, true);
      }),
      vscode.workspace.onDidCloseTextDocument((document) => {
        const key = document.uri.toString();
        clearTimeout(timers.get(key));
        problems.delete(document.uri);
        for (const map of [timers, newest, tasks]) map.delete(key);
      }),
      vscode.languages.registerCompletionItemProvider(selector, completion, ".", '"', "=", " "),
      vscode.languages.registerDocumentFormattingEditProvider(selector, formatting),
      vscode.languages.registerCodeLensProvider(selector, codeLenses),
      vscode.commands.registerCommand("lynx.runTask", runTask),
    ],
  };
}

module.exports = { createBuildFiles };
