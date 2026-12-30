// What the extension knows about Den's commands and output, without VS Code, so that tests
// can check it.

/** The tests in `den test --list`'s output. */
function parseTests(json) {
  const listed = JSON.parse(json);
  if (listed.version !== 1) throw new Error(`den lists tests as version ${listed.version}, which is not known here`);
  return listed.tests;
}

/** What `den editor` answers about a build file. */
function parseEditor(json) {
  const answer = JSON.parse(json);
  if (answer.version !== 1) throw new Error(`den answers editors as version ${answer.version}, which is not known here`);
  return answer;
}

/** An offset in `text`, in UTF-16 units, as Den counts: in bytes of UTF-8. */
function byteOffset(text, offset) {
  return Buffer.byteLength(text.slice(0, offset), "utf8");
}

/** Results in the output of a test run, by the test's name: a failure's text, or null. */
function parseResults(output) {
  const results = new Map();
  for (const line of output.replace(/\x1b\[[0-9;]*m/g, "").split(/\r?\n/)) {
    const passed = /^PASS (\S+)$/.exec(line);
    const failed = /^FAIL (\S+?): (.*)$/.exec(line);
    if (passed) results.set(passed[1], null);
    else if (failed) results.set(failed[1], failed[2]);
    // An exception's text can have more lines, up to the next result.
    else if (results.size > 0 && line && !/^\d+ tests, /.test(line)) {
      const [name, text] = [...results].at(-1);
      if (text !== null) results.set(name, `${text}\n${line}`);
    }
  }
  return results;
}

/** The two sides of an assertEquals failure, for a diff. */
function parseDifference(text) {
  const match = /^AssertionException: expected: ([\s\S]*), actual: ([\s\S]*)$/.exec(text);
  return match && { expected: match[1], actual: match[2] };
}

/** Why `name` cannot be a new project's name, or undefined. */
function nameProblem(name) {
  if (/^[a-z][a-z0-9_-]*$/.test(name)) return undefined;
  return "Use lowercase letters, digits, - and _, starting with a letter.";
}

/** Why `text` cannot be a package to add, or undefined: `text`, or `text@1.2.0`. */
function packageProblem(text) {
  if (/^[a-z][a-z0-9_-]*(@\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?)?$/.test(text)) return undefined;
  return "Type a package's name, such as text, or text@0.1.0.";
}

module.exports = { byteOffset, parseEditor, parseTests, parseResults, parseDifference, nameProblem, packageProblem };
