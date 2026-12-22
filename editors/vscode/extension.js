// The Lynx extension: starts the language server, lynx-lsp (T22.4), for .lynx files, and
// runs and debugs Lynx programs (debug.js). Highlighting needs no code: it is the grammar
// in syntaxes/.

const crypto = require("crypto");
const fs = require("fs");
const path = require("path");
const { execFile } = require("child_process");
const vscode = require("vscode");
const { LanguageClient, TransportKind } = require("vscode-languageclient/node");
const debug = require("./debug");

let client;
let output;

function setting(name, fallback) {
  return vscode.workspace.getConfiguration("lynx").get(name) || fallback;
}

async function startLanguageServer(context) {
  // The setting, or lynx-lsp from the PATH, where the Lynx installers put it.
  const command = setting("server.path", "lynx-lsp");
  const server = { command, transport: TransportKind.stdio };
  client = new LanguageClient(
    "lynx",
    "Lynx",
    { run: server, debug: server },
    { documentSelector: [{ scheme: "file", language: "lynx" }, { scheme: "untitled", language: "lynx" }] }
  );
  try {
    await client.start();
  } catch (error) {
    vscode.window.showWarningMessage(
      `Lynx: cannot start the language server (${command}): ${error.message}. ` +
        "Install Lynx, or set lynx.server.path."
    );
  }
  context.subscriptions.push(client);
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
  output = vscode.window.createOutputChannel("Lynx");
  context.subscriptions.push(output);
  context.subscriptions.push(
    vscode.debug.registerDebugConfigurationProvider("lynx", new LynxDebugProvider(context)),
    vscode.commands.registerCommand("lynx.runFile", async () => {
      const program = activeLynxFile();
      if (!program) return;
      await vscode.window.activeTextEditor.document.save();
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
    vscode.commands.registerCommand("lynx.debugFile", async () => {
      const program = activeLynxFile();
      if (!program) return;
      await vscode.window.activeTextEditor.document.save();
      const folder = vscode.workspace.getWorkspaceFolder(vscode.Uri.file(program));
      await vscode.debug.startDebugging(folder, {
        type: "lynx",
        request: "launch",
        name: `Debug ${path.basename(program)}`,
        program,
      });
    })
  );
  await startLanguageServer(context);
}

function deactivate() {
  return client ? client.stop() : undefined;
}

module.exports = { activate, deactivate };
