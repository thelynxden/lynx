// The Lynx extension: starts the language server, lynx-lsp (T22.4), for .lynx files.
// Highlighting needs no code: it is the grammar in syntaxes/.

const vscode = require("vscode");
const { LanguageClient, TransportKind } = require("vscode-languageclient/node");

let client;

async function activate(context) {
  // The setting, or lynx-lsp from the PATH, where the Lynx installers put it.
  const command = vscode.workspace.getConfiguration("lynx").get("server.path") || "lynx-lsp";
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

function deactivate() {
  return client ? client.stop() : undefined;
}

module.exports = { activate, deactivate };
