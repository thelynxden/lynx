// Package project finds and describes the Lynx project Den works on.
package project

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"

	"github.com/thelynxden/lynx/den/internal/config"
)

// Project is a directory with a lynx.yaml.
type Project struct {
	Dir    string
	Config *config.Config
}

// ErrNotFound means no lynx.yaml was found in the directory or above it.
var ErrNotFound = errors.New("no lynx.yaml in this directory or any parent; create a project with `den new`")

// BuildScript is the programmatic configuration file (Architecture §8).
const BuildScript = "lynx.build.lynx"

// Find looks for lynx.yaml in `start` and its parents, and loads the first one.
func Find(start string) (*Project, error) {
	dir, err := filepath.Abs(start)
	if err != nil {
		return nil, err
	}
	for {
		if _, err := os.Stat(filepath.Join(dir, BuildScript)); err == nil {
			return nil, fmt.Errorf("%s: programmatic builds with lynx.build.lynx arrive in Phase 20; use lynx.yaml for now", filepath.Join(dir, BuildScript))
		}
		if _, err := os.Stat(filepath.Join(dir, config.FileName)); err == nil {
			return Load(dir)
		}
		parent := filepath.Dir(dir)
		if parent == dir {
			return nil, ErrNotFound
		}
		dir = parent
	}
}

// Load reads the project in `dir`.
func Load(dir string) (*Project, error) {
	cfg, err := config.Load(dir)
	if err != nil {
		return nil, err
	}
	return &Project{Dir: dir, Config: cfg}, nil
}

// Path is a path relative to the project, made absolute.
func (p *Project) Path(relative string) string {
	return filepath.Join(p.Dir, filepath.FromSlash(relative))
}

// Entry is the absolute path of the entry module.
func (p *Project) Entry() string {
	return p.Path(p.Config.Source.Entry)
}

// Executable is where a build writes the program.
func (p *Project) Executable() string {
	name := p.Config.Output.Name
	if os.PathSeparator == '\\' {
		name += ".exe"
	}
	return filepath.Join(p.Path(p.Config.Compiler.Output), name)
}
