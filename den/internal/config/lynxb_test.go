package config

import (
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"
)

var testOptions = BuildOptions{OS: "linux", Arch: "x86_64", Env: func(name string) (string, bool) {
	return "from " + name, name == "SET"
}}

const lynxbProject = "project {\n    name = \"app\"\n    version = \"1.0.0\"\n}\n"

func examplePath(parts ...string) string {
	return filepath.Join(append([]string{"..", "..", "..", "docs", "examples"}, parts...)...)
}

// withoutLines forgets where dependencies are, which differs between the formats.
func withoutLines(cfg *Config) *Config {
	for i := range cfg.Dependencies {
		cfg.Dependencies[i].Line = 0
	}
	return cfg
}

// Every pair of files says the same.
func TestBothFormatsAgree(t *testing.T) {
	example, err := os.ReadFile(examplePath("12-build-yaml.yaml"))
	if err != nil {
		t.Fatal(err)
	}
	const project = "Project:\n  Name: app\n  Version: 1.0.0\n"
	tests := []struct{ name, yaml, lynxb string }{
		{"defaults", project, lynxbProject},
		{"example 12", string(example), `
project {
    name = "ExampleApplication"
    version = "1.0.0"
    description = "An example Lynx project"
}
compiler {
    target = native
    optimization = release
    output = "build/"
}
source {
    entry = "src/main.lynx"
    directories = ["src/"]
}
storage.mode = global
dependencies {
    sqlite = "1.0.0"
}
build {
    clean = true
    debugSymbols = false
    warnings = true
    parallel = true
}
output {
    type = executable
    name = "ExampleApplication"
}
`},
		{"dependencies", project + "Dependencies:\n  - Name: sqlite\n    Version: 1.2.0\n  - Name: my-local\n    Path: ../local\n  - Name: remote\n    Git: https://example.com/remote.git\n    Tag: v1.0.0\n  - Name: exact\n    Git: https://example.com/exact.git\n    Commit: abc123\n",
			lynxbProject + `
dependencies.sqlite = "1.2.0"
dependencies {
    my-local = path("../local")
    remote = git("https://example.com/remote.git", tag = "v1.0.0")
    exact = git(
        "https://example.com/exact.git",
        commit = "abc123")
}
`},
		{"registry and storage", project + "  License: MIT\n  Repository: https://example.com\n  Keywords: [text, data]\nStorage:\n  Mode: Project\nOutput:\n  Type: Library\n",
			lynxbProject + `
project {
    license = "MIT"
    repository = "https://example.com"
    keywords = [
        "text" // a line break separates too
        "data",
    ]
}
storage.mode = project
output.type = library
`},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			want, err := Parse("lynx.yaml", []byte(test.yaml))
			if err != nil {
				t.Fatal(err)
			}
			for _, source := range []string{test.lynxb, strings.ReplaceAll(test.lynxb, "\n", "\r\n")} {
				got, err := ParseBuildFile(LynxbName, []byte(source), testOptions)
				if err != nil {
					t.Fatal(err)
				}
				if !reflect.DeepEqual(withoutLines(got.Config), withoutLines(want)) {
					t.Errorf("got  %+v\nwant %+v", got.Config, want)
				}
			}
		})
	}
}

func TestLynxbExamples(t *testing.T) {
	load := func(name string, options BuildOptions) *BuildFile {
		t.Helper()
		file, err := LoadBuildFile(examplePath("build-files", name, LynxbName), options)
		if err != nil {
			t.Fatal(err)
		}
		return file
	}
	release, windows := testOptions, testOptions
	release.Profile, windows.OS = "release", "windows"

	if cfg := load("minimal", testOptions).Config; cfg.Output.Name != "hello" {
		t.Errorf("minimal: %+v", cfg)
	}
	if cfg := load("library", testOptions).Config; cfg.Output.Type != "Library" || cfg.Source.Entry != "src/nbt.lynx" || len(cfg.Project.Keywords) != 2 {
		t.Errorf("library: %+v", cfg)
	}
	application := load("application", testOptions).Config
	if application.Output.Name != "weather" || application.Compiler.Optimization != "Debug" || application.Compiler.Output != "out/" || len(application.Dependencies) != 3 {
		t.Errorf("application: %+v", application)
	}
	if cfg := load("application", release).Config; cfg.Output.Name != "weather-2.1.0" || cfg.Compiler.Optimization != "Release" {
		t.Errorf("application, release: %+v", cfg)
	}
	if cfg := load("application", windows).Config; cfg.Output.Name != "Weather" {
		t.Errorf("application, Windows: %+v", cfg)
	}

	server := load("minecraft-server", testOptions)
	if len(server.Imports) != 4 || server.Imports[1].Text != `import * as Files from "lynx:filesystem";` || server.Imports[1].Line != 3 {
		t.Errorf("imports: %+v", server.Imports)
	}
	if len(server.Tasks) != 2 {
		t.Fatalf("tasks: %+v", server.Tasks)
	}
	generate, image := server.Tasks[0], server.Tasks[1]
	if generate.Name != "generateBlocks" || !generate.BeforeBuild || generate.Inputs[0] != "data/blocks.txt" || generate.Outputs[0] != "src/generated/blocks.lynx" {
		t.Errorf("generateBlocks: %+v", generate)
	}
	if image.BeforeBuild || !reflect.DeepEqual(image.After, []string{"build"}) || !strings.HasSuffix(strings.TrimSpace(image.Run.Text), "}") {
		t.Errorf("image: %+v", image)
	}
}

func TestLynxbValues(t *testing.T) {
	tests := []struct{ name, source, want string }{
		{"text", `output.name = "a\t\"\\\$\u{41}"`, "a\t\"\\$A"},
		{"reference", `output.name = "${project.name}-${project.version}"`, "app-1.0.0"},
		{"bare reference", `output.name = project.version`, "1.0.0"},
		{"let", "let kind = \"x\"\nlet both = \"${kind}${8}${true}\"\noutput.name = both", "x8true"},
		{"environment", `output.name = env("SET")`, "from SET"},
		{"fallback", `output.name = env("UNSET") ?? env("OTHER") ?? "local"`, "local"},
		{"fallback in text", `output.name = "n-${env("UNSET") ?? "local"}"`, "n-local"},
		{"later wins", "output.name = \"a\"\noutput { name = \"b\" }", "b"},
		{"when", "output.name = \"no\"\nwhen os == \"linux\" && arch != \"aarch64\" {\n output.name = \"yes\"\n}", "yes"},
		{"and before or", "output.name = \"no\"\nwhen os == \"linux\" || os == \"macos\" && arch == \"aarch64\" {\n output.name = \"yes\"\n}", "yes"},
		{"when not", "output.name = \"no\"\nwhen env(\"UNSET\") ?? \"\" != \"\" { output.name = \"yes\" }", "no"},
		{"comments", "/* one\n { */ output.name /* two */ = \"//x\" // three", "//x"},
		{"long text", "output.name = \"\"\"\n    one\n      ${project.name}\n\n    two\n    \"\"\"", "one\n  app\n\ntwo"},
		{"long text on one line", `output.name = """a "quoted" b"""`, `a "quoted" b`},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			file, err := ParseBuildFile(LynxbName, []byte(lynxbProject+test.source), testOptions)
			if err != nil {
				t.Fatal(err)
			}
			if got := file.Config.Output.Name; got != test.want {
				t.Errorf("got %q, want %q", got, test.want)
			}
		})
	}

	file, err := ParseBuildFile(LynxbName, []byte(lynxbProject+"source.directories += [\"gen/\"]\n"), testOptions)
	if err != nil || !reflect.DeepEqual(file.Config.Source.Directories, []string{"src/", "gen/"}) {
		t.Errorf("+=: %+v, %v", file, err)
	}
}

// Braces in strings, characters, and comments are not the end of a `run` block.
func TestRunBlocks(t *testing.T) {
	const code = "\n        // } \" '\n        /* } */ if (a) { b('}', '\\'', \"\\\"}\"); }\n    "
	file, err := ParseBuildFile(LynxbName, []byte(lynxbProject+"task x {\n    run {"+code+"}\n}\ntask y { after = [x] }\n"), testOptions)
	if err != nil {
		t.Fatal(err)
	}
	if run := file.Tasks[0].Run; run.Text != code || run.Line != 6 || run.Column != 10 {
		t.Errorf("%+v", run)
	}
	if file.Tasks[1].Run != nil || file.Tasks[1].After[0] != "x" {
		t.Errorf("%+v", file.Tasks[1])
	}
}

func TestLongLines(t *testing.T) {
	text := lynxbProject + "project.keywords = [" + strings.Repeat("\"\", ", 1<<18) + "]"
	start := time.Now()
	if _, err := ParseBuildFile(LynxbName, []byte(text), testOptions); err == nil {
		t.Error("expected an error")
	}
	if took := time.Since(start); took > 5*time.Second {
		t.Errorf("took %v", took)
	}
}

func TestLynxbErrors(t *testing.T) {
	// The project takes four lines, so each source starts on line 5.
	tests := []struct{ name, source, want string }{
		{"unknown setting", "compiler.optimizaton = release", "project.lynxb:5:1: unknown setting `compiler.optimizaton`; did you mean `compiler.optimization`?"},
		{"unknown setting in a block", "compiler {\n    speed = 9\n}", "project.lynxb:6:5: unknown setting `compiler.speed`; `compiler` has `optimization`, `output`, or `target`"},
		{"PascalCase", "Compiler.Target = native", "did you mean `compiler.target`?"},
		{"unknown block", "zzzzzz.x = 1", "there are `project`"},
		{"unknown in a profile", "profile p { output.nam = \"x\" }", ":5:13: unknown setting `output.nam`"},
		{"unknown in a when", "when os == \"macos\" { output.nam = \"x\" }", "unknown setting `output.nam`"},
		{"bad choice", "compiler.optimization = releas", "5:25: `compiler.optimization` must be `debug` or `release`, not `releas`; did you mean `release`?"},
		{"bad boolean", "build.clean = \"yes\"", "`build.clean` must be `true` or `false`"},
		{"no quotes", "output.name = weather", "5:15: unknown name `weather`; text needs quotes"},
		{"not a list", "source.directories = \"src/\"", "must be a list"},
		{"absolute path", "source.entry = \"/main.lynx\"", "must be relative to the project"},
		{"bad version", "project.version = \"one\"", "is not a version like 1.0.0"},
		{"bad name", "project.name = \"1app\"", "must start with a letter"},
		{"bad repository", "project.repository = \"javascript:x\"", "must be an https:// address"},
		{"bad keyword", "project.keywords = [\"Text\"]", "`Text` is not a keyword"},
		{"many keywords", "project.keywords = [\"aa\", \"bb\", \"cc\", \"dd\", \"ee\", \"ff\"]", "at most 5 keywords"},
		{"add to text", "output.name += \"x\"", "`+=` is for lists"},
		{"semicolon", "output.name = \"x\";", "5:18: settings end with their line, without `;`"},
		{"two on a line", "build.clean = true build.warnings = true", "5:20: expected the end of the line, found `build`"},
		{"colon", "output.name: \"x\"", "expected `=` or `{` after `output.name`, found `:`"},
		{"no value", "output.name =\n", "expected a value, found the end of the line"},
		{"open text", "output.name = \"x", "5:15: this text has no closing quote"},
		{"open block", "output {\n", "this block has no `}`"},
		{"open list", "project.keywords = [\"aa\"", "this list has no `]`"},
		{"open comment", "/* x", "this comment has no `*/`"},
		{"extra brace", "}", "expected a setting, found `}`"},
		{"escape", `output.name = "\q"`, "5:16: unknown escape sequence"},
		{"column in characters", `output.name = "äöü\q"`, "5:19: unknown escape sequence"},
		{"environment", "output.name = env(\"UNSET\")", "the environment variable UNSET is not set"},
		{"not set yet", "output.name = output.name", "`output.name` is not set before this line"},
		{"list in text", "output.name = \"${source.directories}\"", "a list cannot be part of text"},
		{"call", "output.name = shell(\"ls\")", "`shell(...)` cannot be used here"},
		{"path elsewhere", "output.name = path(\"x\")", "only for dependencies"},
		{"let twice", "let a = \"1\"\nlet a = \"2\"", "6:1: `a` already has a value"},
		{"let os", "let os = \"x\"", "`os` is the build's own"},
		{"system", "when os == \"window\" { }", "5:12: `os` is `windows`, `macos`, or `linux`, never \"window\""},
		{"condition", "when os { }", "expected `==` or `!=`, found `{`"},
		{"nested task", "output { task x { } }", "a task cannot be inside a block"},

		{"env in the fixed part", "project.description = env(\"SET\")", "`env` cannot be used here: `project`, `dependencies`"},
		{"let in the fixed part", "let a = \"x\"\nproject.description = a", "6:23: `a` cannot be used here"},
		{"when in the fixed part", "when os == \"linux\" { source.entry = \"x\" }", "`source.entry` cannot be set in `when`"},
		{"profile in the fixed part", "profile x { output { type = library } }", "`output.type` cannot be set in a profile"},

		{"dependency version", "dependencies.x = \"one\"", "\"one\" is not a version"},
		{"dependency name", "dependencies.Big = \"1.0.0\"", "must be lowercase letters"},
		{"dependency twice", "dependencies.x = \"1.0.0\"\ndependencies.x = \"2.0.0\"", "6:1: dependency `x` is listed twice (first on line 5)"},
		{"git without tag", "dependencies.x = git(\"https://example.com\")", "needs exactly one of `tag` and `commit`"},
		{"git argument", "dependencies.x = git(\"https://example.com\", branch = \"main\")", "`git` does not take `branch` here"},

		{"empty task", "task x { }", "task `x` does nothing"},
		{"task twice", "task x { run { } }\ntask x { run { } }", "there are two tasks `x` (the first on line 5)"},
		{"task build", "task build { run { } }", "`build` is the project's own build"},
		{"unknown task", "task x { after = [biuld] }", "runs after `biuld`, which is not a task; did you mean `build`?"},
		{"before and after", "task x {\n after = [build]\n before = build\n}", "these tasks wait for each other: build -> x -> build"},
		{"task cycle", "task x { after = [y] }\ntask y { after = [x] }", "5:1: these tasks wait for each other: x -> y -> x"},
		{"let keyword", "let class = \"x\"", "`class` cannot be a `let` name"},
		{"let with a dash", "let a-b = \"x\"", "`a-b` cannot be a `let` name"},
		{"number as text", "output.name = 8", "must be text in quotes"},
		{"large number", "let a = 99999999999999999999", "is too large"},
		{"task setting", "task x { input = [] }", "a task has no `input`; did you mean `inputs`?"},
		{"open run", "task x { run { \"}\" }", "has no `}`"},
		{"open import", "import { a } from \"b\"", "this `import` has no `;`"},
		{"missing include", "include \"none.lynxb\"", "cannot read \"none.lynxb\""},
		{"doubling text", "project.description = \"0123456789\"\n" + strings.Repeat("project.description = \"${project.description}${project.description}\"\n", 60), "this text is too long"},
		{"doubling list", strings.Repeat("source.directories += source.directories\n", 60), "`source.directories` is too long"},
		{"deep", strings.Repeat("a { ", 1000), "nested too deeply"},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			_, err := ParseBuildFile(LynxbName, []byte(lynxbProject+test.source), testOptions)
			if err == nil {
				t.Fatalf("expected an error containing %q", test.want)
			}
			if !strings.Contains(err.Error(), test.want) {
				t.Errorf("error %q does not contain %q", err, test.want)
			}
		})
	}
	for source, want := range map[string]string{
		"":                           "`project.name` is required",
		"project.name = \"x\"":       "`project.version` is required",
		"project.version = \"\xff\"": "not UTF-8",
	} {
		if _, err := ParseBuildFile(LynxbName, []byte(source), testOptions); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("%q: got %v, want %q", source, err, want)
		}
	}
	options := testOptions
	options.Profile = "relase"
	_, err := ParseBuildFile(LynxbName, []byte(lynxbProject+"profile release { }"), options)
	if err == nil || !strings.Contains(err.Error(), "there is no profile `relase`; did you mean `release`?") {
		t.Errorf("unknown profile: %v", err)
	}
}

func TestIncludes(t *testing.T) {
	dir := t.TempDir()
	write := func(name, text string) {
		t.Helper()
		path := filepath.Join(dir, name)
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	load := func(main string) (*BuildFile, error) {
		write("app/"+LynxbName, main+"\n"+lynxbProject)
		return LoadBuildFile(filepath.Join(dir, "app", LynxbName), testOptions)
	}
	write("shared.lynxb", "include \"deep/more.lynxb\"\nlet suffix = \"-x\"\nbuild.warnings = false\n")
	write("deep/more.lynxb", "build.clean = true\ncompiler.output = \"out/\"\n")
	file, err := load("include \"../shared.lynxb\"\nbuild.clean = false\noutput.name = \"a${suffix}\"")
	if err != nil {
		t.Fatal(err)
	}
	if cfg := file.Config; cfg.Build.Clean || cfg.Build.Warnings || cfg.Compiler.Output != "out/" || cfg.Output.Name != "a-x" {
		t.Errorf("%+v", cfg)
	}

	for text, want := range map[string]string{
		"include \"shared.lynxb\"":      "shared.lynxb:1:1: \"shared.lynxb\" includes itself",
		"task x { run { } }":            "an included file cannot have tasks",
		"import * as a from \"b\";":     "an included file cannot import",
		"dependencies.x = \"1.0.0\"":    "cannot be set in an included file",
		"\n  build.claen = true":        "shared.lynxb:2:3: unknown setting `build.claen`",
		"compiler { output = \"x\" ] }": "shared.lynxb:1:25: expected the end of the line, found `]`",
	} {
		write("shared.lynxb", text)
		if _, err := load("include \"../shared.lynxb\""); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("%q: got %v, want %q", text, err, want)
		}
	}
}

// A dependency's build file is read, never evaluated: what it needs may not be here.
func TestParseFixed(t *testing.T) {
	cfg, err := ParseFixed(LynxbName, []byte(lynxbProject+`
import { x } from "./missing.lynx";
include "missing.lynxb"
let secret = env("NOT_SET")
source.entry = "src/lib.lynx"
output.type = library
output.name = secret
future.setting = 1
dependencies.other = "1.0.0"
task x { run { launch(); } }
`))
	if err != nil {
		t.Fatal(err)
	}
	if cfg.Project.Name != "app" || cfg.Source.Entry != "src/lib.lynx" || cfg.Output.Type != "Library" || len(cfg.Dependencies) != 1 {
		t.Errorf("%+v", cfg)
	}
	if _, err := ParseFixed(LynxbName, []byte(lynxbProject+"let a = \"x\"\nproject.license = a")); err == nil || !strings.Contains(err.Error(), "`a` cannot be used here") {
		t.Errorf("got %v", err)
	}
}

func FuzzBuildFile(f *testing.F) {
	for _, name := range []string{"minimal", "library", "application", "minecraft-server"} {
		data, err := os.ReadFile(examplePath("build-files", name, LynxbName))
		if err != nil {
			f.Fatal(err)
		}
		f.Add(data)
	}
	f.Add([]byte(lynxbProject + "output.name = \"\"\"\n  a\n ${env(\"X\") ?? \"\\u{41}\"}\n  \"\"\"\nwhen os != \"macos\" || arch == \"x86_64\" { build.clean = true }"))
	f.Fuzz(func(t *testing.T, data []byte) {
		// No file of the computer is read: the directory does not exist.
		path := filepath.Join("no-such-directory", LynxbName)
		file, err := ParseBuildFile(path, data, testOptions)
		if (file == nil) == (err == nil) {
			t.Fatalf("got %v and %v", file, err)
		}
		if formatted, err := FormatLynxb(path, data); err == nil {
			if again, err := FormatLynxb(path, formatted); err != nil || string(again) != string(formatted) {
				t.Fatalf("formatting twice differs: %v\n%q\n%q", err, formatted, again)
			}
		} else if strings.Contains(err.Error(), "a bug in Den") {
			t.Fatal(err)
		}
		SuggestLynxb(string(data), len(data)/2, func(string) []string { return nil })
		fixed, fixedErr := ParseFixed(path, data)
		if err == nil && (fixedErr != nil || !reflect.DeepEqual(fixed.Project, file.Config.Project) || !reflect.DeepEqual(fixed.Dependencies, file.Config.Dependencies)) {
			t.Fatalf("the fixed part differs: %+v, %v", fixed, fixedErr)
		}
	})
}
