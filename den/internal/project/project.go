// Package project finds and describes the Lynx project Den works on.
package project

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"

	"github.com/thelynxden/lynx/den/internal/config"
)

// Project is a directory with a project.lynxb, a lynx.yaml, or a lynx.build.lynx.
type Project struct {
	Dir string
	// Config is the project's configuration; for a build file, once it has run.
	Config *config.Config
	// Script is the build file's path, when the project has one (Architecture §8).
	Script string
	// Tasks are the build file's tasks, and Program the program it was compiled into.
	Tasks   []config.Task
	Program string
	// File is the project's project.lynxb, when it has one.
	File *config.BuildFile
}

// ErrNotFound means no project was found in the directory or above it.
var ErrNotFound = errors.New("no project.lynxb, lynx.yaml, or lynx.build.lynx in this directory or any parent; create a project with `den new`")

// BuildScript is the programmatic configuration file (Architecture §8).
const BuildScript = "lynx.build.lynx"

// Find looks for a project in `start` and its parents, and loads the first one. A project
// has project.lynxb, to which `profile` applies, or one of the older files, where
// lynx.build.lynx takes precedence over lynx.yaml. The configuration of a lynx.build.lynx
// comes from running it (build.Builder.Configure).
func Find(start, profile string) (*Project, error) {
	dir, err := filepath.Abs(start)
	if err != nil {
		return nil, err
	}
	for {
		if isFile(filepath.Join(dir, config.LynxbName)) {
			return loadLynxb(dir, profile)
		}
		older := isFile(filepath.Join(dir, BuildScript)) || isFile(filepath.Join(dir, config.FileName))
		if older && profile != "" {
			return nil, fmt.Errorf("--profile needs a %s, and this project has none", config.LynxbName)
		}
		if script := filepath.Join(dir, BuildScript); isFile(script) {
			return &Project{Dir: dir, Script: script}, nil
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

func loadLynxb(dir, profile string) (*Project, error) {
	for _, other := range []string{config.FileName, BuildScript} {
		if isFile(filepath.Join(dir, other)) {
			return nil, fmt.Errorf("%s has both %s and %s; a project has one of them", dir, config.LynxbName, other)
		}
	}
	file, err := config.LoadBuildFile(filepath.Join(dir, config.LynxbName), config.HostOptions(profile))
	if err != nil {
		return nil, err
	}
	return &Project{Dir: dir, Config: file.Config, File: file}, nil
}

func isFile(path string) bool {
	info, err := os.Stat(path)
	return err == nil && !info.IsDir()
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
