const assert = require("assert");
const { test } = require("node:test");
const { byteOffset, nameProblem, packageProblem, parseDifference, parseEditor, parseResults, parseTests } = require("../den");

test("tests are listed", () => {
  assert.deepStrictEqual(parseTests('{"version":1,"tests":[{"name":"a","file":"/x.lynx","line":2}]}')[0].line, 2);
  assert.throws(() => parseTests('{"version":2,"tests":[]}'));
  assert.throws(() => parseTests("error: something"));
});

test("results are read, with colors and long failures", () => {
  const results = parseResults(
    "Running 3 tests of app\r\nPASS adds\n\x1b[1;31mFAIL\x1b[0m Suite.fails: AssertionException: expected: a\nb, actual: c\n    at main\nPASS last\n3 tests, 2 passed, 1 failed\n"
  );
  assert.deepStrictEqual([...results.keys()], ["adds", "Suite.fails", "last"]);
  assert.strictEqual(results.get("adds"), null);
  assert.strictEqual(results.get("Suite.fails"), "AssertionException: expected: a\nb, actual: c\n    at main");
  assert.strictEqual(parseResults("error[E0103]: no\n").size, 0);
});

test("a failed assertEquals has two sides", () => {
  assert.deepStrictEqual(parseDifference("AssertionException: expected: 5, actual: 4"), { expected: "5", actual: "4" });
  assert.strictEqual(parseDifference("OverflowException: integer overflow"), null);
});

test("names are checked before Den sees them", () => {
  for (const good of ["hello", "my-app_2"]) assert.strictEqual(nameProblem(good), undefined);
  for (const bad of ["", "Hello", "../x", "a b", "--library"]) assert.ok(nameProblem(bad), bad);
  for (const good of ["text", "text@0.1.0", "x@1.0.0-rc.1"]) assert.strictEqual(packageProblem(good), undefined);
  for (const bad of ["--path", "text@latest", "a;b", "text@"]) assert.ok(packageProblem(bad), bad);
});

test("den editor's answers are read, and offsets are bytes", () => {
  assert.deepStrictEqual(parseEditor('{"version":1,"problems":[],"tasks":[]}').tasks, []);
  assert.throws(() => parseEditor('{"version":2}'));
  assert.strictEqual(byteOffset("é😀x", 3), 6);
});
