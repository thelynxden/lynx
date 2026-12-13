package storage

import (
	"errors"
	"path/filepath"
	"testing"

	"github.com/thelynxden/lynx/den/internal/config"
)

func TestPrecedence(t *testing.T) {
	project := filepath.Join("work", "app")
	global := &config.Config{Storage: config.Storage{Mode: "Global"}}
	local := &config.Config{Storage: config.Storage{Mode: "Project", Directory: ".lynx"}}
	custom := &config.Config{Storage: config.Storage{Mode: "Project", Directory: "cache/lynx"}}
	home := func() (string, error) { return filepath.Join("users", "ada"), nil }
	noEnv := func(string) string { return "" }
	lynxHome := func(key string) string {
		if key == "LYNX_HOME" {
			return filepath.Join("C:", "lynx-home")
		}
		return ""
	}
	tests := []struct {
		name   string
		cfg    *config.Config
		getenv func(string) string
		want   string
	}{
		{"LYNX_HOME wins over the project", local, lynxHome, filepath.Join("C:", "lynx-home")},
		{"LYNX_HOME wins over the default", global, lynxHome, filepath.Join("C:", "lynx-home")},
		{"project mode", local, noEnv, filepath.Join(project, ".lynx")},
		{"project mode with a directory", custom, noEnv, filepath.Join(project, "cache", "lynx")},
		{"global mode", global, noEnv, filepath.Join("users", "ada", ".lynx")},
		{"no configuration", nil, noEnv, filepath.Join("users", "ada", ".lynx")},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			s, err := Locate(project, test.cfg, test.getenv, home)
			if err != nil {
				t.Fatal(err)
			}
			if s.Root != test.want {
				t.Errorf("got %q, want %q", s.Root, test.want)
			}
		})
	}
	if _, err := Locate(project, global, noEnv, func() (string, error) { return "", errors.New("no home") }); err == nil {
		t.Error("expected an error without a home directory")
	}
}

func TestDirCreatesTheLayout(t *testing.T) {
	s := &Storage{Root: t.TempDir()}
	for _, parts := range [][]string{{"cache", "compiler"}, {"cache", "dependencies"}, {"cache", "artifacts"}, {"packages"}, {"metadata"}, {"tmp"}} {
		dir, err := s.Dir(parts...)
		if err != nil {
			t.Fatal(err)
		}
		if want := filepath.Join(append([]string{s.Root}, parts...)...); dir != want {
			t.Errorf("got %q, want %q", dir, want)
		}
	}
}
