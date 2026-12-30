// The Lynx extension: starts the language server, lynx-lsp (T22.4), for .lynx files, runs
// and debugs Lynx programs (debug.js), runs tests (testing.js), and has tasks and commands
// for Den. Highlighting needs no code: it is the grammar in syntaxes/.

const crypto = require("crypto");
const fs = require("fs");
const path = require("path");
const { execFile } = require("child_process");
const vscode = require("vscode");
const { LanguageClient, TransportKind } = require("vscode-languageclient/node");
const debug = require("./debug");
const { createBuildFiles } = require("./buildfile");
const { nameProblem, packageProblem } = require("./den");
const { createTesting } = require("./testing");

const DOWNLOAD = "https://lynxlang.dev/download";
const PACKAGES = "https://den.lynxlang.dev/packages";

let client;
let output;
let status;

function setting(name, fallback) {
  return vscode.workspace.getConfiguration("lynx").get(name) || fallback;
}

/** What the language server is told: the settings that lynx-lsp's `Settings` has. */
function serverSettings() {
  const settings = vscode.workspace.getConfiguration("lynx");
  const chosen = ["referenceFiles", "codeLens", "typeHints", "parameterHints"].map((name) => [name, settings.get(name)]);
  // Completing a call shows its parameters: the server names VS Code's command for that.
  return { ...Object.fromEntries(chosen), triggerParameterHints: true };
}

async function startLanguageServer() {
  // The setting, or lynx-lsp from the PATH, where the Lynx installers put it.
  const command = setting("server.path", "lynx-lsp");
  const server = { command, transport: TransportKind.stdio };
  const files = vscode.workspace.createFileSystemWatcher("**/{*.lynx,*.lynxb,lynx.yaml,lynx.lock}");
  client = new LanguageClient(
    "lynx",
    "Lynx",
    { run: server, debug: server },
    {
      documentSelector: [{ scheme: "file", language: "lynx" }, { scheme: "untitled", language: "lynx" }],
      initializationOptions: serverSettings(),
      outputChannel: output,
      synchronize: { fileEvents: files },
    }
  );
  status.busy = true;
  status.text = "Lynx: starting";
  status.severity = vscode.LanguageStatusSeverity.Information;
  try {
    await client.start();
    const version = await run(command, ["--version"]).catch(() => "");
    status.text = version.trim().replace(/^lynx-lsp/, "Lynx") || "Lynx";
    status.detail = "Language server";
  } catch (error) {
    client = undefined;
    status.text = "Lynx: not running";
    status.severity = vscode.LanguageStatusSeverity.Error;
    output.appendLine(`Cannot start ${command}: ${error.message}`);
    const missing = error.code === "ENOENT" || /ENOENT/.test(error.message);
    vscode.window
      .showWarningMessage(
        missing
          ? "Lynx is not installed, or VS Code does not see it yet. Without it there is highlighting, but no errors or completion."
          : `Lynx: cannot start the language server (${command}): ${error.message}`,
        ...(missing ? ["Download Lynx", "Set its path"] : ["Show the output"])
      )
      .then((choice) => {
        if (choice === "Download Lynx") vscode.env.openExternal(vscode.Uri.parse(DOWNLOAD));
        if (choice === "Set its path") vscode.commands.executeCommand("workbench.action.openSettings", "lynx.server.path");
        if (choice === "Show the output") output.show();
      });
  } finally {
    status.busy = false;
  }
}

async function stopLanguageServer() {
  const stopping = client;
  client = undefined;
  if (stopping) await stopping.stop().catch(() => {});
}

/** The Den project of the open file, or the only one in the workspace, or null. */
async function currentProject() {
  const editor = vscode.window.activeTextEditor;
  const near = editor && editor.document.uri.scheme === "file" && debug.findProject(editor.document.uri.fsPath, fs.existsSync);
  if (near) return near;
  const files = await vscode.workspace.findFiles("**/{project.lynxb,lynx.yaml}", "**/{node_modules,.lynx,build,target}/**", 50);
  if (files.length === 1) return path.dirname(files[0].fsPath);
  const chosen = await vscode.window.showQuickPick(
    files.map((file) => ({ label: path.basename(path.dirname(file.fsPath)), description: vscode.workspace.asRelativePath(file), project: path.dirname(file.fsPath) })),
    { placeHolder: "Which project?" }
  );
  return chosen ? chosen.project : null;
}

async function newProject() {
  const name = await vscode.window.showInputBox({ title: "New Lynx project", prompt: "Its name, which is also its folder's", value: "hello", validateInput: nameProblem });
  if (!name) return;
  const kind = await vscode.window.showQuickPick(
    [
      { label: "Application", description: "a program to run", args: [] },
      { label: "Library", description: "a package for other projects", args: ["--library"] },
    ],
    { title: "New Lynx project" }
  );
  if (!kind) return;
  const folder = vscode.workspace.workspaceFolders && vscode.workspace.workspaceFolders[0].uri;
  const chosen = await vscode.window.showOpenDialog({ canSelectFolders: true, canSelectFiles: false, defaultUri: folder, openLabel: "Create it here", title: `Where should ${name} go?` });
  if (!chosen) return;
  const parent = chosen[0].fsPath;
  try {
    output.append(await run(setting("den.path", "den"), ["new", name, ...kind.args, "--color=never"], parent));
  } catch (error) {
    vscode.window.showErrorMessage(`Lynx: ${(error.output || error.message).trim()}`);
    return;
  }
  const project = vscode.Uri.file(path.join(parent, name));
  const open = await vscode.window.showInformationMessage(`Created ${name}.`, "Open", "Open in a new window");
  if (open) vscode.commands.executeCommand("vscode.openFolder", project, { forceNewWindow: open !== "Open" });
}

async function addPackage() {
  const project = await currentProject();
  if (!project) {
    vscode.window.showErrorMessage("Lynx: packages are added to Den projects, and none is open.");
    return;
  }
  const name = await vscode.window.showInputBox({ title: `Add a package to ${path.basename(project)}`, prompt: "Its name on den.lynxlang.dev", placeHolder: "text", validateInput: (text) => (text ? packageProblem(text) : undefined) });
  if (!name) return;
  await vscode.window.withProgress({ location: vscode.ProgressLocation.Notification, title: `Adding ${name}` }, async () => {
    try {
      output.append(await run(setting("den.path", "den"), ["add", name, "--color=never"], project));
      vscode.window.setStatusBarMessage(`Added ${name}`, 5000);
    } catch (error) {
      vscode.window.showErrorMessage(`Lynx: ${(error.output || error.message).trim()}`);
    }
  });
}

/** Tasks for each Den project: `den build`, `den run`, and so on. */
class DenTasks {
  async provideTasks() {
    const tasks = [];
    for (const file of await vscode.workspace.findFiles("**/{project.lynxb,lynx.yaml}", "**/{node_modules,.lynx,build,target}/**", 20)) {
      const folder = vscode.workspace.getWorkspaceFolder(file);
      if (!folder) continue;
      const project = path.relative(folder.uri.fsPath, path.dirname(file.fsPath)).replace(/\\/g, "/");
      const all = [["build"], ["build", "--release"], ["run"], ["test"], ["clean"]];
      for (const [command, ...args] of all) {
        const definition = { type: "den", command, ...(args.length ? { args } : {}), ...(project ? { project } : {}) };
        tasks.push(this.task(folder, definition));
      }
    }
    return tasks;
  }

  resolveTask(task) {
    const folder = task.scope && task.scope.uri ? task.scope : (vscode.workspace.workspaceFolders || [])[0];
    return folder && task.definition.command ? this.task(folder, task.definition) : undefined;
  }

  task(folder, definition) {
    const args = [definition.command, ...(definition.args || [])];
    const cwd = path.join(folder.uri.fsPath, definition.project || "");
    const name = args.join(" ") + (definition.project ? ` (${definition.project})` : "");
    const task = new vscode.Task(definition, folder, name, "den", new vscode.ProcessExecution(setting("den.path", "den"), args, { cwd }), "$den");
    if (definition.command === "build") task.group = vscode.TaskGroup.Build;
    if (definition.command === "test") task.group = vscode.TaskGroup.Test;
    if (definition.command === "clean") task.group = vscode.TaskGroup.Clean;
    return task;
  }
}

/** The file a command is for: the URI a code lens gives, or the open one. */
function lynxFile(uri) {
  if (typeof uri === "string") return vscode.Uri.parse(uri).fsPath;
  if (uri instanceof vscode.Uri) return uri.fsPath;
  return activeLynxFile();
}

async function save(file) {
  const document = vscode.workspace.textDocuments.find((open) => open.uri.fsPath === file);
  if (document) await document.save();
}

/** Runs a program to completion, resolving with its output, or rejecting with it. */
function run(file, args, cwd) {
  return new Promise((resolve, reject) => {
    execFile(file, args, { cwd, maxBuffer: 64 * 1024 * 1024 }, (error, stdout, stderr) => {
      if (error) {
        error.output = `${stdout}${stderr}`;
        reject(error);
      } else {
        resolve(`${stdout}${stderr}`);
      }
    });
  });
}

/** Builds `program` (in debug mode, with Lynx debug information); returns the executable. */
async function buildForDebugging(context, program) {
  const lynxc = setting("lynxc.path", "lynxc");
  const den = setting("den.path", "den");
  const project = debug.findProject(program, fs.existsSync);
  const name = path.basename(project || program, ".lynx");
  const key = crypto.createHash("sha256").update(project || program).digest("hex").slice(0, 12);
  const outDir = path.join(context.globalStorageUri.fsPath, "debug", `${name}-${key}`);
  fs.mkdirSync(outDir, { recursive: true });
  const executable = debug.executablePath(outDir, name, process.platform);
  let planFile;
  if (project) {
    // Den knows where the project's entry module and packages are.
    const metadata = JSON.parse(await run(den, ["metadata", "--color=never"], project));
    planFile = path.join(outDir, "build-plan.json");
    fs.writeFileSync(planFile, JSON.stringify(debug.buildPlan(metadata, executable), null, 2));
  }
  output.appendLine(`Building ${project || program} for debugging`);
  await run(lynxc, debug.buildArgs({ program, output: executable, planFile }), project || path.dirname(program));
  return { executable, project };
}

class LynxDebugProvider {
  constructor(context) {
    this.context = context;
  }

  provideDebugConfigurations() {
    return [{ type: "lynx", request: "launch", name: "Debug Lynx program", program: "${file}" }];
  }

  // F5 without a launch.json: debug the open .lynx file.
  resolveDebugConfiguration(folder, config) {
    if (!config.type && !config.request && !config.name) {
      const editor = vscode.window.activeTextEditor;
      if (!editor || editor.document.languageId !== "lynx") return config;
      return { type: "lynx", request: "launch", name: "Debug Lynx program", program: "${file}" };
    }
    if (!config.program) config.program = "${file}";
    return config;
  }

  // Builds the program, then starts the native debugger on it; this `lynx` session itself
  // never starts.
  async resolveDebugConfigurationWithSubstitutedVariables(folder, config) {
    const program = config.program;
    if (!program || !program.endsWith(".lynx")) {
      vscode.window.showErrorMessage("Lynx: `program` must be a .lynx file.");
      return undefined;
    }
    const installed = new Set(vscode.extensions.all.map((extension) => extension.id.toLowerCase()));
    const kind = debug.chooseDebugger(setting("debugger", "auto"), installed, process.platform);
    if (!kind) {
      const choice = await vscode.window.showErrorMessage(
        "Lynx: debugging needs the CodeLLDB extension or Microsoft's C/C++ extension.",
        "Install CodeLLDB"
      );
      if (choice) {
        vscode.commands.executeCommand("workbench.extensions.installExtension", debug.CODELLDB);
      }
      return undefined;
    }
    let built;
    try {
      built = await vscode.window.withProgress(
        { location: vscode.ProgressLocation.Notification, title: `Lynx: building ${path.basename(program)}` },
        () => buildForDebugging(this.context, program)
      );
    } catch (error) {
      output.appendLine(error.output || error.message);
      output.show(true);
      vscode.window.showErrorMessage("Lynx: the build failed; the Lynx output panel shows why.");
      return undefined;
    }
    const native = debug.nativeConfiguration(kind, {
      name: config.name,
      program: built.executable,
      args: config.args,
      cwd: config.cwd || built.project || path.dirname(program),
      env: config.env,
      stopOnEntry: config.stopOnEntry,
      platform: process.platform,
    });
    await vscode.debug.startDebugging(folder, native, { noDebug: !!config.noDebug });
    return undefined;
  }
}

function activeLynxFile() {
  const editor = vscode.window.activeTextEditor;
  if (!editor || editor.document.languageId !== "lynx") {
    vscode.window.showErrorMessage("Lynx: open a .lynx file first.");
    return null;
  }
  return editor.document.uri.fsPath;
}

async function activate(context) {
  output = vscode.window.createOutputChannel("Lynx", { log: true });
  status = vscode.languages.createLanguageStatusItem("lynx", { language: "lynx" });
  status.name = "Lynx";
  status.command = { command: "lynx.restartServer", title: "Restart" };
  const testing = createTesting({ den: () => setting("den.path", "den"), output, run });
  const buildFiles = createBuildFiles({ den: () => setting("den.path", "den"), output });
  context.subscriptions.push(output, status, ...testing.subscriptions, ...buildFiles.subscriptions);
  context.subscriptions.push(
    vscode.debug.registerDebugConfigurationProvider("lynx", new LynxDebugProvider(context)),
    vscode.tasks.registerTaskProvider("den", new DenTasks()),
    vscode.commands.registerCommand("lynx.newProject", newProject),
    vscode.commands.registerCommand("lynx.addPackage", addPackage),
    vscode.commands.registerCommand("lynx.findPackages", () => vscode.env.openExternal(vscode.Uri.parse(PACKAGES))),
    vscode.commands.registerCommand("lynx.showOutput", () => output.show()),
    vscode.commands.registerCommand("lynx.restartServer", async () => {
      await stopLanguageServer();
      await startLanguageServer();
    }),
    vscode.commands.registerCommand("lynx.openSource", () => vscode.commands.executeCommand("editor.action.goToImplementation")),
    vscode.commands.registerCommand("lynx.runTest", (uri, name) => testing.runNamed(vscode.Uri.parse(uri).fsPath, name)),
    // From the language server's lenses, which know only the protocol's types.
    vscode.commands.registerCommand("lynx.showReferences", async (uri, position) => {
      const target = vscode.Uri.parse(uri);
      const at = new vscode.Position(position.line, position.character);
      const all = (await vscode.commands.executeCommand("vscode.executeReferenceProvider", target, at)) || [];
      const uses = all.filter((found) => !(found.uri.toString() === target.toString() && found.range.contains(at)));
      await vscode.commands.executeCommand("editor.action.showReferences", target, at, uses);
    }),
    vscode.workspace.onDidChangeConfiguration(async (change) => {
      const names = ["server.path", "referenceFiles", "codeLens", "typeHints", "parameterHints"];
      if (names.some((name) => change.affectsConfiguration(`lynx.${name}`))) {
        await stopLanguageServer();
        await startLanguageServer();
      }
    }),
    vscode.commands.registerCommand("lynx.runFile", async (uri) => {
      const program = lynxFile(uri);
      if (!program) return;
      await save(program);
      const project = debug.findProject(program, fs.existsSync);
      const { command, args } = debug.runCommand({
        program,
        project,
        lynxc: setting("lynxc.path", "lynxc"),
        den: setting("den.path", "den"),
      });
      // The program itself is the terminal's process, so its output stays when it ends.
      const terminal = vscode.window.createTerminal({
        name: `Lynx: ${path.basename(project || program)}`,
        cwd: project || path.dirname(program),
        shellPath: command,
        shellArgs: args,
      });
      terminal.show();
    }),
    vscode.commands.registerCommand("lynx.debugFile", async (uri) => {
      const program = lynxFile(uri);
      if (!program) return;
      await save(program);
      const folder = vscode.workspace.getWorkspaceFolder(vscode.Uri.file(program));
      await vscode.debug.startDebugging(folder, {
        type: "lynx",
        request: "launch",
        name: `Debug ${path.basename(program)}`,
        program,
      });
    })
  );
  await startLanguageServer();
  // For the integration tests.
  return { testing };
}

function deactivate() {
  return stopLanguageServer();
}

module.exports = { activate, deactivate };
