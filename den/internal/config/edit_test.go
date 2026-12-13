package config

import (
	"flag"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

var update = flag.Bool("update", false, "rewrite the golden files")

// golden compares `got` with testdata/<name>, or rewrites it with -update.
func golden(t *testing.T, name string, got []byte) {
	t.Helper()
	path := filepath.Join("testdata", name)
	if *update {
		if err := os.WriteFile(path, got, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	want, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	normalize := func(b []byte) string { return strings.ReplaceAll(string(b), "\r\n", "\n") }
	if normalize(got) != normalize(want) {
		t.Errorf("%s differs:\n--- got\n%s\n--- want\n%s", name, got, want)
	}
}

func source(t *testing.T) []byte {
	t.Helper()
	data, err := os.ReadFile(filepath.Join("testdata", "commented.yaml"))
	if err != nil {
		t.Fatal(err)
	}
	return data
}

func TestAddKeepsComments(t *testing.T) {
	out, err := AddDependency(source(t), Dependency{Name: "json", Version: "2.1.0"})
	if err != nil {
		t.Fatal(err)
	}
	golden(t, "added.yaml", out)
	if _, err := Parse("lynx.yaml", out); err != nil {
		t.Errorf("the edited file is invalid: %v", err)
	}
}

func TestAddReplacesAnEntry(t *testing.T) {
	out, err := AddDependency(source(t), Dependency{Name: "sqlite", Version: "1.4.0"})
	if err != nil {
		t.Fatal(err)
	}
	golden(t, "replaced.yaml", out)
}

func TestAddToAFileWithoutDependencies(t *testing.T) {
	out, err := AddDependency([]byte("# Hello.\nProject:\n  Name: app\n  Version: 1.0.0\n"), Dependency{Name: "lib", Git: "https://example.com/lib.git", Tag: "v1.0.0"})
	if err != nil {
		t.Fatal(err)
	}
	golden(t, "first-dependency.yaml", out)
}

func TestRemoveKeepsComments(t *testing.T) {
	out, err := RemoveDependency(source(t), "local")
	if err != nil {
		t.Fatal(err)
	}
	golden(t, "removed.yaml", out)
	if _, err := RemoveDependency(source(t), "missing"); err == nil {
		t.Error("removing a missing dependency must fail")
	}
}

func TestSetVersion(t *testing.T) {
	out, err := SetDependencyVersion(source(t), "sqlite", "1.9.0")
	if err != nil {
		t.Fatal(err)
	}
	golden(t, "updated.yaml", out)
	if _, err := SetDependencyVersion(source(t), "local", "2.0.0"); err == nil {
		t.Error("a path dependency has no version to set")
	}
}
