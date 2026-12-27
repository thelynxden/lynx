// Integration tests: downloads VS Code, opens editors/vscode/sample with this extension,
// and runs index.js inside it (`npm run test:integration`; on Linux without a display,
// `xvfb-run -a npm run test:integration`). The language server and compiler come from the
// repository's target/debug, and so does Den: build them first (`cargo build -p lynxc -p
// lynx_lsp`, and `go build -o ../target/debug/ ./cmd/den` in den).

const fs = require("fs");
const os = require("os");
const path = require("path");
const { runTests } = require("@vscode/test-electron");

async function main() {
  const extension = path.resolve(__dirname, "..", "..");
  const bin = path.resolve(extension, "..", "..", "target", "debug");
  const exe = process.platform === "win32" ? ".exe" : "";
  for (const tool of ["lynxc", "lynx-lsp", "den"]) {
    if (!fs.existsSync(path.join(bin, tool + exe))) {
      throw new Error(`${tool} is not built in ${bin}: run cargo build -p lynxc -p lynx_lsp, and go build in den`);
    }
  }
  // The tools under test come first on the PATH of VS Code and the extension.
  process.env.PATH = bin + path.delimiter + process.env.PATH;
  // Not the user's own packages and caches.
  process.env.LYNX_HOME = fs.mkdtempSync(path.join(os.tmpdir(), "lynx-integration-"));
  await runTests({
    extensionDevelopmentPath: extension,
    extensionTestsPath: path.join(__dirname, "index.js"),
    launchArgs: [path.join(extension, "sample"), "--disable-extensions", "--disable-workspace-trust"],
    extensionTestsEnv: { PATH: process.env.PATH, LYNX_HOME: process.env.LYNX_HOME },
  });
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
