package config

import (
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

func TestExample12Parses(t *testing.T) {
	data, err := os.ReadFile(filepath.Join("..", "..", "..", "docs", "examples", "12-build-yaml.yaml"))
	if err != nil {
		t.Fatal(err)
	}
	cfg, err := Parse("lynx.yaml", data)
	if err != nil {
		t.Fatal(err)
	}
	want := &Config{
		Project:      Project{Name: "ExampleApplication", Version: "1.0.0", Description: "An example Lynx project"},
		Compiler:     Compiler{Target: "Native", Optimization: "Release", Output: "build/"},
		Source:       Source{Entry: "src/main.lynx", Directories: []string{"src/"}},
		Storage:      Storage{Mode: "Global"},
		Dependencies: []Dependency{{Name: "sqlite", Version: "1.0.0", Line: 21}},
		Build:        Build{Clean: true, DebugSymbols: false, Warnings: true, Parallel: true},
		Output:       Output{Type: "Executable", Name: "ExampleApplication"},
	}
	if !reflect.DeepEqual(cfg, want) {
		t.Errorf("got  %+v\nwant %+v", cfg, want)
	}
}

func TestDefaults(t *testing.T) {
	cfg, err := Parse("lynx.yaml", []byte("Project:\n  Name: hello\n  Version: 0.1.0\n"))
	if err != nil {
		t.Fatal(err)
	}
	if cfg.Compiler.Optimization != "Debug" || cfg.Compiler.Output != "build/" ||
		cfg.Source.Entry != "src/main.lynx" || cfg.Storage.Mode != "Global" ||
		!cfg.Build.Warnings || cfg.Output.Type != "Executable" || cfg.Output.Name != "hello" {
		t.Errorf("unexpected defaults: %+v", cfg)
	}
	cfg, err = Parse("lynx.yaml", []byte("Project:\n  Name: hello\n  Version: 0.1.0\nStorage:\n  Mode: Project\n"))
	if err != nil {
		t.Fatal(err)
	}
	if cfg.Storage.Directory != ".lynx" {
		t.Errorf("project storage defaults to .lynx, got %q", cfg.Storage.Directory)
	}
}

func TestDependencyKinds(t *testing.T) {
	cfg, err := Parse("lynx.yaml", []byte(`Project:
  Name: app
  Version: 1.0.0
Dependencies:
  - Name: sqlite
    Version: 1.2.0
  - Name: local
    Path: ../local
  - Name: remote
    Git: https://example.com/remote.git
    Tag: v1.0.0
`))
	if err != nil {
		t.Fatal(err)
	}
	var kinds []string
	for _, d := range cfg.Dependencies {
		kinds = append(kinds, d.Kind())
	}
	if got := strings.Join(kinds, " "); got != "registry path git" {
		t.Errorf("kinds: %s", got)
	}
}

func TestErrors(t *testing.T) {
	const project = "Project:\n  Name: app\n  Version: 1.0.0\n"
	tests := []struct {
		name, yaml, want string
	}{
		{"empty", "", "lynx.yaml: the file is empty"},
		{"no name", "Project:\n  Version: 1.0.0\n", "`Project.Name` is required"},
		{"no version", "Project:\n  Name: app\n", "`Project.Version` is required"},
		{"bad version", "Project:\n  Name: app\n  Version: one\n", "is not a version like 1.0.0"},
		{"bad name", "Project:\n  Name: 1app\n  Version: 1.0.0\n", "must start with a letter"},
		{"unknown top key", project + "Compilr:\n  Target: Native\n", "lynx.yaml:4: unknown key `Compilr` in the file"},
		{"camel case", project + "build:\n  Clean: true\n", "keys are PascalCase: `Build`"},
		{"unknown nested key", project + "Build:\n  Clean: true\n  Fast: true\n", "lynx.yaml:6: unknown key `Fast` in Build"},
		{"bad boolean", project + "Build:\n  Clean: yes please\n", "lynx.yaml:5: `Build.Clean` must be `true` or `false`"},
		{"bad repository", "Project:\n  Name: x\n  Version: 1.0.0\n  Repository: javascript:x\n", "lynx.yaml:4: `Project.Repository` must be an https:// address"},
		{"bad keyword", "Project:\n  Name: x\n  Version: 1.0.0\n  Keywords: [Text]\n", "`Text` is not a keyword"},
		{"many keywords", "Project:\n  Name: x\n  Version: 1.0.0\n  Keywords: [aa, bb, cc, dd, ee, ff]\n", "at most 5 keywords"},
		{"bad choice", project + "Compiler:\n  Optimization: Fast\n", "`Compiler.Optimization` must be `Debug` or `Release`"},
		{"absolute path", project + "Source:\n  Entry: /src/main.lynx\n", "must be relative to the project"},
		{"repeated key", project + "Project:\n  Name: other\n", "`Project` is given twice"},
		{"not a list", project + "Dependencies:\n  Name: sqlite\n", "`Dependencies` must be a list"},
		{"dependency without source", project + "Dependencies:\n  - Name: sqlite\n", "lynx.yaml:5: dependency `sqlite` needs a `Version`"},
		{"two sources", project + "Dependencies:\n  - Name: x\n    Version: 1.0.0\n    Path: ../x\n", "has more than one of"},
		{"git without tag", project + "Dependencies:\n  - Name: x\n    Git: https://example.com/x.git\n", "needs exactly one of `Tag` and `Commit`"},
		{"bad dependency name", project + "Dependencies:\n  - Name: Big\n    Version: 1.0.0\n", "must be lowercase letters"},
		{"duplicate dependency", project + "Dependencies:\n  - Name: x\n    Version: 1.0.0\n  - Name: x\n    Version: 2.0.0\n", "listed twice (first on line 5)"},
		{"invalid yaml", "Project: [\n", "invalid YAML"},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			_, err := Parse("lynx.yaml", []byte(test.yaml))
			if err == nil {
				t.Fatalf("expected an error containing %q", test.want)
			}
			if !strings.Contains(err.Error(), test.want) {
				t.Errorf("error %q does not contain %q", err, test.want)
			}
		})
	}
}
