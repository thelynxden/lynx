package config

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestMigrateYAML(t *testing.T) {
	out, err := MigrateYAML(FileName, source(t))
	if err != nil {
		t.Fatal(err)
	}
	golden(t, "migrated.lynxb", out)
}

// Comments survive wherever they are, and odd text stays the same text.
func TestMigrateOddYAML(t *testing.T) {
	const text = `# first

# about the project
Project: # behind the section
  # above the name
  Name: app # behind the name
  Version: "1.0.0"
  Description: "a \"quoted\" ${text} \\ \u00e9\nsecond line"
  Keywords:
    # above an item
    - one # behind an item
    - two
Storage:
  Mode: Project
  Directory: null # the default
Build: {Clean: true, Warnings: false}
Source:
  Directories: []
Dependencies:
  # above a dependency
  - Name: a # why a
    Version: 1.0.0 # which a
  - Path: ../b
    Name: b
  - {Name: c, Git: "https://example.com/c", Commit: abc}
  # after all
# the end
`
	out, err := MigrateYAML(FileName, []byte(text))
	if err != nil {
		t.Fatal(err)
	}
	for line := range strings.SplitSeq(text, "\n") {
		if _, comment, ok := strings.Cut(line, "# "); ok && !strings.Contains(string(out), comment) {
			t.Errorf("the comment %q is lost in\n%s", comment, out)
		}
	}
	golden(t, "migrated-odd.lynxb", out)
}

// Every lynx.yaml in the repository becomes a file with the same configuration, which
// MigrateYAML checks itself.
func TestMigrateTheRepository(t *testing.T) {
	list, err := exec.Command("git", "ls-files", "--full-name", ":/*.yaml").Output()
	if err != nil {
		t.Skip("not in a git checkout")
	}
	count := 0
	for name := range strings.FieldsSeq(string(list)) {
		base := filepath.Base(name)
		if base != FileName && base != "12-build-yaml.yaml" {
			continue
		}
		path := filepath.Join("..", "..", "..", filepath.FromSlash(name))
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := MigrateYAML(path, data); err != nil {
			t.Error(err)
		}
		count++
	}
	if count < 2 {
		t.Errorf("only %d files", count)
	}
}

func TestMigrateBuild(t *testing.T) {
	cfg := defaults()
	cfg.Project = Project{Name: "App", Version: "1.0.0", Description: "Text"}
	cfg.Compiler.Optimization, cfg.Compiler.Output, cfg.Output.Name = "Release", "out/", "App"
	cfg.Dependencies = []Dependency{{Name: "a", Version: "1.0.0"}, {Name: "b", Path: "../b"}}
	out, err := MigrateBuild(cfg, []Task{{Name: "make things"}, {Name: "build", DependsOn: []string{"make things"}}}, "lynx.build.lynx.old")
	if err != nil {
		t.Fatal(err)
	}
	golden(t, "migrated-build.lynxb", out)
}
