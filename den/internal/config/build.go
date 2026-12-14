package config

import (
	"encoding/json"
	"fmt"
)

// Task is a build task a build file registers (Architecture §8.1).
type Task struct {
	Name      string   `json:"name"`
	DependsOn []string `json:"dependsOn"`
}

// information is what a build file's program prints: lynx:build's
// `LynxBuildInformation.toJson`, version 1.
type information struct {
	Version int `json:"version"`
	Project struct {
		Name, Version, Description string
	} `json:"project"`
	Compiler struct {
		Target, Optimization, Output string
	} `json:"compiler"`
	Output struct {
		Entry, Type, Name string
	} `json:"output"`
	Dependencies []struct {
		Name, Version, Path, Git, Tag, Commit string
	} `json:"dependencies"`
	Tasks []Task `json:"tasks"`
}

// FromBuild validates the configuration a build file printed as JSON; `file` names the
// build file in errors. Settings lynx:build has no API for keep their defaults.
func FromBuild(file string, data []byte) (*Config, []Task, error) {
	var info information
	if err := json.Unmarshal(data, &info); err != nil || info.Version != 1 {
		return nil, nil, &Error{File: file, Message: "the build program printed something Den cannot read; it must print only through `build`'s tasks"}
	}
	fail := func(format string, args ...any) (*Config, []Task, error) {
		return nil, nil, &Error{File: file, Message: fmt.Sprintf(format, args...)}
	}
	cfg := defaults()
	cfg.Project.Name, cfg.Project.Version, cfg.Project.Description = info.Project.Name, info.Project.Version, info.Project.Description
	if info.Compiler.Optimization != "" {
		cfg.Compiler.Optimization = info.Compiler.Optimization
	}
	if info.Compiler.Output != "" {
		cfg.Compiler.Output = info.Compiler.Output
	}
	if info.Output.Entry != "" {
		cfg.Source.Entry = info.Output.Entry
	}
	if info.Output.Type != "" {
		cfg.Output.Type = info.Output.Type
	}
	cfg.Output.Name = info.Output.Name
	for what, path := range map[string]string{"the compiler's output": cfg.Compiler.Output, "the entry": cfg.Source.Entry} {
		if !isRelative(path) {
			return fail("%s must be relative to the project, not %q", what, path)
		}
	}
	for _, d := range info.Dependencies {
		dep := Dependency{Name: d.Name, Version: d.Version, Path: d.Path, Git: d.Git, Tag: d.Tag, Commit: d.Commit}
		if message := checkDependency(dep, cfg.Dependencies); message != "" {
			return fail("%s", message)
		}
		cfg.Dependencies = append(cfg.Dependencies, dep)
	}
	if err := cfg.finish(file, 0); err != nil {
		return nil, nil, err
	}
	return cfg, info.Tasks, nil
}
