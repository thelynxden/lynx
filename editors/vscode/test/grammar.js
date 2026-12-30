// T22.1, T28.8: snapshot tests of the grammars on docs/examples/*.lynx and the build files.
//
// Tokenizes each example with VS Code's TextMate engine and compares the result with
// test/snapshots/<example>.snap. `npm run update-snapshots` rewrites the snapshots; review
// their diff before committing.

const fs = require("fs");
const path = require("path");
const vsctm = require("vscode-textmate");
const oniguruma = require("vscode-oniguruma");

const root = path.join(__dirname, "..");
const examples = path.join(root, "..", "..", "docs", "examples");
const snapshots = path.join(__dirname, "snapshots");
const update = process.argv.includes("--update");

async function loadGrammars() {
  const wasm = fs.readFileSync(require.resolve("vscode-oniguruma/release/onig.wasm"));
  await oniguruma.loadWASM(wasm.buffer.slice(wasm.byteOffset, wasm.byteOffset + wasm.byteLength));
  const registry = new vsctm.Registry({
    onigLib: Promise.resolve({
      createOnigScanner: (patterns) => new oniguruma.OnigScanner(patterns),
      createOnigString: (text) => new oniguruma.OnigString(text),
    }),
    loadGrammar: async (scopeName) => {
      const name = { "source.lynx": "lynx", "source.lynxb": "lynxb" }[scopeName];
      if (!name) return null;
      const file = path.join(root, "syntaxes", `${name}.tmLanguage.json`);
      return vsctm.parseRawGrammar(fs.readFileSync(file, "utf8"), file);
    },
  });
  return { ".lynx": await registry.loadGrammar("source.lynx"), ".lynxb": await registry.loadGrammar("source.lynxb") };
}

// Each source line, then one line per token: its text and scopes (without the language's own).
function snapshot(grammar, text) {
  const out = [];
  let stack = vsctm.INITIAL;
  for (const line of text.replace(/\r\n/g, "\n").split("\n")) {
    const result = grammar.tokenizeLine(line, stack);
    out.push(`> ${line}`);
    for (const token of result.tokens) {
      const piece = line.substring(token.startIndex, token.endIndex);
      if (piece.trim() === "") continue;
      const scopes = token.scopes.filter((scope) => scope !== "source.lynx" && scope !== "source.lynxb");
      out.push(`  ${JSON.stringify(piece)} ${scopes.join(" ")}`);
    }
    stack = result.ruleStack;
  }
  return out.join("\n") + "\n";
}

async function main() {
  const grammars = await loadGrammars();
  fs.mkdirSync(snapshots, { recursive: true });
  const files = fs.readdirSync(examples).filter((name) => name.endsWith(".lynx")).sort();
  for (const name of fs.readdirSync(path.join(examples, "build-files"))) {
    const file = path.join("build-files", name, "project.lynxb");
    if (fs.existsSync(path.join(examples, file))) files.push(file);
  }
  // build-files/minimal/project.lynxb has the snapshot build-files-minimal.snap.
  const snapshotOf = (name) => (name.endsWith(".lynxb") ? path.dirname(name).split(path.sep).join("-") : name.replace(/\.lynx$/, "")) + ".snap";
  if (files.length === 0) throw new Error(`no examples in ${examples}`);
  let failed = 0;
  for (const name of files) {
    const actual = snapshot(grammars[path.extname(name)], fs.readFileSync(path.join(examples, name), "utf8"));
    const file = path.join(snapshots, snapshotOf(name));
    if (update) {
      fs.writeFileSync(file, actual);
      continue;
    }
    const expected = fs.existsSync(file) ? fs.readFileSync(file, "utf8").replace(/\r\n/g, "\n") : null;
    if (expected === actual) continue;
    failed++;
    if (expected === null) {
      console.error(`${name}: no snapshot; run \`npm run update-snapshots\``);
      continue;
    }
    const want = expected.split("\n");
    const got = actual.split("\n");
    const at = want.findIndex((line, index) => line !== got[index]);
    console.error(`${name}: snapshot differs at line ${at + 1}`);
    console.error(`  expected: ${want[at]}`);
    console.error(`  actual:   ${got[at]}`);
  }
  for (const snap of fs.readdirSync(snapshots)) {
    if (!files.some((name) => snapshotOf(name) === snap)) {
      if (update) fs.rmSync(path.join(snapshots, snap));
      else {
        console.error(`${snap}: its example is gone; run \`npm run update-snapshots\``);
        failed++;
      }
    }
  }
  if (failed > 0) process.exit(1);
  console.log(update ? `wrote ${files.length} snapshots` : `${files.length} snapshots match`);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
