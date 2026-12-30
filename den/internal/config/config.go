// Package config reads and validates lynx.yaml (Specification §24.1).
//
// The file is decoded from YAML nodes rather than into tagged structs, so every problem
// is reported with its line number, and unknown keys are errors instead of being ignored.
package config

import (
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strings"

	"go.yaml.in/yaml/v4"
	"golang.org/x/mod/semver"
)

// FileName is the name of the project configuration file.
const FileName = "lynx.yaml"

// Config is a validated lynx.yaml, with defaults filled in.
type Config struct {
	Project      Project
	Compiler     Compiler
	Source       Source
	Storage      Storage
	Dependencies []Dependency
	Build        Build
	Output       Output
}

type Project struct {
	Name        string
	Version     string
	Description string
	// License, Repository and Keywords are shown by the registry.
	License    string
	Repository string
	Keywords   []string
}

type Compiler struct {
	// Target is "Native", the only target so far.
	Target string
	// Optimization is "Debug" (overflow checks) or "Release".
	Optimization string
	// Output is the directory for build results, relative to the project.
	Output string
}

type Source struct {
	// Entry is the module with `main` (or a library's main module), relative to the project.
	Entry       string
	Directories []string
}

type Storage struct {
	// Mode is "Global" or "Project" (Architecture §7).
	Mode string
	// Directory is the storage directory in project mode, relative to the project.
	Directory string
}

// Dependency is one entry of `Dependencies`: from the registry (Version), a local
// directory (Path), or a git repository (Git with Tag or Commit).
type Dependency struct {
	Name    string
	Version string
	Path    string
	Git     string
	Tag     string
	Commit  string
	// Line is where the entry is in lynx.yaml.
	Line int
}

// Kind says where a dependency comes from.
func (d Dependency) Kind() string {
	switch {
	case d.Path != "":
		return "path"
	case d.Git != "":
		return "git"
	default:
		return "registry"
	}
}

type Build struct {
	// Clean builds from scratch, ignoring the build cache.
	Clean bool
	// DebugSymbols is accepted; debug information arrives with the LLVM backend (T18.6).
	DebugSymbols bool
	// Warnings shows compiler warnings.
	Warnings bool
	// Parallel is accepted; programs are compiled whole, in one process (Architecture §3.1).
	Parallel bool
}

type Output struct {
	// Type is "Executable" or "Library". A library has no `main` and is used as a
	// dependency.
	Type string
	// Name is the executable's name, without `.exe`.
	Name string
}

// Error is a problem in lynx.yaml or project.lynxb, at a line and, if known, a column.
type Error struct {
	File    string
	Line    int
	Column  int
	Message string
}

func (e *Error) Error() string {
	if e.Column > 0 {
		return fmt.Sprintf("%s:%d:%d: %s", e.File, e.Line, e.Column, e.Message)
	}
	if e.Line > 0 {
		return fmt.Sprintf("%s:%d: %s", e.File, e.Line, e.Message)
	}
	return fmt.Sprintf("%s: %s", e.File, e.Message)
}

// Load reads and validates the lynx.yaml in `dir`.
func Load(dir string) (*Config, error) {
	path := filepath.Join(dir, FileName)
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, err
	}
	return Parse(path, data)
}

// keyword is a topic that the registry lists packages under.
var keyword = regexp.MustCompile(`^[a-z0-9][a-z0-9-]{1,23}$`)

// PackageName is what a package's name must look like: it is written in import
// specifiers (Specification §19.2).
var PackageName = regexp.MustCompile(`^[a-z][a-z0-9_-]*$`)

// Parse validates the content of a lynx.yaml; `file` names it in errors.
func Parse(file string, data []byte) (*Config, error) {
	var doc yaml.Node
	if err := yaml.Unmarshal(data, &doc); err != nil {
		return nil, &Error{File: file, Line: yamlErrorLine(err), Message: cleanYAMLError(err)}
	}
	p := &parser{file: file}
	cfg := defaults()
	if len(doc.Content) == 0 {
		return nil, &Error{File: file, Message: "the file is empty; it needs at least a `Project` with a `Name` and `Version`"}
	}
	root := doc.Content[0]
	p.mapping(root, "the file", map[string]func(*yaml.Node){
		"Project": func(n *yaml.Node) {
			p.mapping(n, "Project", map[string]func(*yaml.Node){
				"Name":        func(v *yaml.Node) { cfg.Project.Name = p.str(v, "Project.Name") },
				"Version":     func(v *yaml.Node) { cfg.Project.Version = p.str(v, "Project.Version") },
				"Description": func(v *yaml.Node) { cfg.Project.Description = p.str(v, "Project.Description") },
				"License":     func(v *yaml.Node) { cfg.Project.License = p.str(v, "Project.License") },
				"Repository": func(v *yaml.Node) {
					cfg.Project.Repository = p.str(v, "Project.Repository")
					if !strings.HasPrefix(cfg.Project.Repository, "https://") {
						p.fail(v, "`Project.Repository` must be an https:// address")
					}
				},
				"Keywords": func(v *yaml.Node) {
					for _, item := range p.sequence(v, "Project.Keywords") {
						word := p.str(item, "Project.Keywords")
						if !keyword.MatchString(word) {
							p.fail(item, "`%s` is not a keyword: use 2 to 24 lowercase letters, digits and `-`", word)
						}
						cfg.Project.Keywords = append(cfg.Project.Keywords, word)
					}
					if len(cfg.Project.Keywords) > 5 {
						p.fail(v, "a package has at most 5 keywords")
					}
				},
			})
		},
		"Compiler": func(n *yaml.Node) {
			p.mapping(n, "Compiler", map[string]func(*yaml.Node){
				"Target": func(v *yaml.Node) { cfg.Compiler.Target = p.choice(v, "Compiler.Target", "Native") },
				"Optimization": func(v *yaml.Node) {
					cfg.Compiler.Optimization = p.choice(v, "Compiler.Optimization", "Debug", "Release")
				},
				"Output": func(v *yaml.Node) { cfg.Compiler.Output = p.relative(v, "Compiler.Output") },
			})
		},
		"Source": func(n *yaml.Node) {
			p.mapping(n, "Source", map[string]func(*yaml.Node){
				"Entry": func(v *yaml.Node) { cfg.Source.Entry = p.relative(v, "Source.Entry") },
				"Directories": func(v *yaml.Node) {
					cfg.Source.Directories = nil
					for _, item := range p.sequence(v, "Source.Directories") {
						cfg.Source.Directories = append(cfg.Source.Directories, p.relative(item, "Source.Directories"))
					}
				},
			})
		},
		"Storage": func(n *yaml.Node) {
			p.mapping(n, "Storage", map[string]func(*yaml.Node){
				"Mode": func(v *yaml.Node) { cfg.Storage.Mode = p.choice(v, "Storage.Mode", "Global", "Project") },
				"Directory": func(v *yaml.Node) {
					if !isNull(v) {
						cfg.Storage.Directory = p.relative(v, "Storage.Directory")
					}
				},
			})
		},
		"Dependencies": func(n *yaml.Node) {
			for _, item := range p.sequence(n, "Dependencies") {
				dep := Dependency{Line: item.Line}
				p.mapping(item, "a dependency", map[string]func(*yaml.Node){
					"Name":    func(v *yaml.Node) { dep.Name = p.str(v, "Name") },
					"Version": func(v *yaml.Node) { dep.Version = p.str(v, "Version") },
					"Path":    func(v *yaml.Node) { dep.Path = p.str(v, "Path") },
					"Git":     func(v *yaml.Node) { dep.Git = p.str(v, "Git") },
					"Tag":     func(v *yaml.Node) { dep.Tag = p.str(v, "Tag") },
					"Commit":  func(v *yaml.Node) { dep.Commit = p.str(v, "Commit") },
				})
				p.dependency(item, &dep, cfg.Dependencies)
				cfg.Dependencies = append(cfg.Dependencies, dep)
			}
		},
		"Build": func(n *yaml.Node) {
			p.mapping(n, "Build", map[string]func(*yaml.Node){
				"Clean":        func(v *yaml.Node) { cfg.Build.Clean = p.boolean(v, "Build.Clean") },
				"DebugSymbols": func(v *yaml.Node) { cfg.Build.DebugSymbols = p.boolean(v, "Build.DebugSymbols") },
				"Warnings":     func(v *yaml.Node) { cfg.Build.Warnings = p.boolean(v, "Build.Warnings") },
				"Parallel":     func(v *yaml.Node) { cfg.Build.Parallel = p.boolean(v, "Build.Parallel") },
			})
		},
		"Output": func(n *yaml.Node) {
			p.mapping(n, "Output", map[string]func(*yaml.Node){
				"Type": func(v *yaml.Node) { cfg.Output.Type = p.choice(v, "Output.Type", "Executable", "Library") },
				"Name": func(v *yaml.Node) { cfg.Output.Name = p.str(v, "Output.Name") },
			})
		},
	})
	if p.err != nil {
		return nil, p.err
	}
	return cfg, cfg.finish(file, root.Line)
}

// defaults is a configuration with every default filled in.
func defaults() *Config {
	return &Config{
		Compiler: Compiler{Target: "Native", Optimization: "Debug", Output: "build/"},
		Source:   Source{Entry: "src/main.lynx", Directories: []string{"src/"}},
		Storage:  Storage{Mode: "Global"},
		Build:    Build{Warnings: true, Parallel: true},
		Output:   Output{Type: "Executable"},
	}
}

// finish checks the project's name and version, and fills in the defaults that depend on
// other settings. `line` is where errors about the project point.
func (cfg *Config) finish(file string, line int) error {
	switch {
	case cfg.Project.Name == "":
		return &Error{File: file, Line: line, Message: "`Project.Name` is required"}
	case !PackageName.MatchString(strings.ToLower(cfg.Project.Name)):
		return &Error{File: file, Message: fmt.Sprintf("`Project.Name` %q must start with a letter and contain only letters, digits, `-`, and `_`", cfg.Project.Name)}
	case cfg.Project.Version == "":
		return &Error{File: file, Line: line, Message: "`Project.Version` is required"}
	case !ValidVersion(cfg.Project.Version):
		return &Error{File: file, Message: fmt.Sprintf("`Project.Version` %q is not a version like 1.0.0", cfg.Project.Version)}
	}
	if cfg.Output.Name == "" {
		cfg.Output.Name = cfg.Project.Name
	}
	if cfg.Storage.Mode == "Project" && cfg.Storage.Directory == "" {
		cfg.Storage.Directory = ".lynx"
	}
	return nil
}

// ValidVersion reports whether `v` is a semantic version without a `v`: 1.2.3.
func ValidVersion(v string) bool {
	return !strings.HasPrefix(v, "v") && semver.IsValid("v"+v) && strings.Count(v, ".") >= 2
}

type parser struct {
	file string
	err  error
}

func (p *parser) fail(n *yaml.Node, format string, args ...any) {
	if p.err == nil {
		p.err = &Error{File: p.file, Line: n.Line, Message: fmt.Sprintf(format, args...)}
	}
}

// mapping calls the handler of each key; unknown and repeated keys are errors.
func (p *parser) mapping(n *yaml.Node, what string, keys map[string]func(*yaml.Node)) {
	if p.err != nil {
		return
	}
	if isNull(n) {
		return
	}
	if n.Kind != yaml.MappingNode {
		p.fail(n, "%s must be a mapping of keys to values", what)
		return
	}
	seen := map[string]bool{}
	for i := 0; i+1 < len(n.Content); i += 2 {
		key, value := n.Content[i], n.Content[i+1]
		handler, ok := keys[key.Value]
		if !ok {
			known := make([]string, 0, len(keys))
			for k := range keys {
				known = append(known, "`"+k+"`")
			}
			sort.Strings(known)
			hint := ""
			for k := range keys {
				if strings.EqualFold(k, key.Value) {
					hint = fmt.Sprintf(" (keys are PascalCase: `%s`)", k)
				}
			}
			p.fail(key, "unknown key `%s` in %s%s; expected one of %s", key.Value, what, hint, strings.Join(known, ", "))
			return
		}
		if seen[key.Value] {
			p.fail(key, "`%s` is given twice in %s", key.Value, what)
			return
		}
		seen[key.Value] = true
		handler(value)
		if p.err != nil {
			return
		}
	}
}

func (p *parser) sequence(n *yaml.Node, what string) []*yaml.Node {
	if p.err != nil || isNull(n) {
		return nil
	}
	if n.Kind != yaml.SequenceNode {
		p.fail(n, "`%s` must be a list", what)
		return nil
	}
	return n.Content
}

func (p *parser) str(n *yaml.Node, what string) string {
	if p.err != nil {
		return ""
	}
	if n.Kind != yaml.ScalarNode || isNull(n) {
		p.fail(n, "`%s` must be text", what)
		return ""
	}
	return n.Value
}

func (p *parser) boolean(n *yaml.Node, what string) bool {
	if p.err != nil {
		return false
	}
	switch strings.ToLower(n.Value) {
	case "true":
		return true
	case "false":
		return false
	}
	p.fail(n, "`%s` must be `true` or `false`", what)
	return false
}

func (p *parser) choice(n *yaml.Node, what string, options ...string) string {
	value := p.str(n, what)
	for _, option := range options {
		if value == option {
			return value
		}
	}
	if p.err == nil {
		quoted := make([]string, len(options))
		for i, o := range options {
			quoted[i] = "`" + o + "`"
		}
		p.fail(n, "`%s` must be %s, not %q", what, strings.Join(quoted, " or "), value)
	}
	return ""
}

// relative is a path relative to the project; absolute paths would not move with it.
func (p *parser) relative(n *yaml.Node, what string) string {
	value := p.str(n, what)
	if !isRelative(value) {
		p.fail(n, "`%s` must be relative to the project, not %q", what, value)
	}
	return value
}

func isRelative(path string) bool {
	return path == "" || !(filepath.IsAbs(path) || strings.HasPrefix(path, "/") || strings.HasPrefix(path, "\\"))
}

func (p *parser) dependency(n *yaml.Node, dep *Dependency, earlier []Dependency) {
	if p.err != nil {
		return
	}
	if message := checkDependency(*dep, earlier); message != "" {
		p.fail(n, "%s", message)
	}
}

// checkDependency says what is wrong with a dependency, or "".
func checkDependency(dep Dependency, earlier []Dependency) string {
	switch {
	case dep.Name == "":
		return "a dependency needs a `Name`"
	case !PackageName.MatchString(dep.Name):
		return fmt.Sprintf("dependency name %q must be lowercase letters, digits, `-`, and `_`, starting with a letter", dep.Name)
	}
	sources := 0
	for _, s := range []string{dep.Version, dep.Path, dep.Git} {
		if s != "" {
			sources++
		}
	}
	switch {
	case sources == 0:
		return fmt.Sprintf("dependency `%s` needs a `Version`, a `Path`, or a `Git` repository", dep.Name)
	case sources > 1:
		return fmt.Sprintf("dependency `%s` has more than one of `Version`, `Path`, and `Git`", dep.Name)
	case dep.Version != "" && !ValidVersion(dep.Version):
		return fmt.Sprintf("dependency `%s`: %q is not a version like 1.0.0", dep.Name, dep.Version)
	case dep.Git != "" && (dep.Tag == "") == (dep.Commit == ""):
		return fmt.Sprintf("git dependency `%s` needs exactly one of `Tag` and `Commit`", dep.Name)
	case dep.Git == "" && (dep.Tag != "" || dep.Commit != ""):
		return fmt.Sprintf("dependency `%s`: `Tag` and `Commit` go with `Git`", dep.Name)
	}
	for _, other := range earlier {
		if other.Name == dep.Name {
			if other.Line > 0 {
				return fmt.Sprintf("dependency `%s` is listed twice (first on line %d)", dep.Name, other.Line)
			}
			return fmt.Sprintf("dependency `%s` is listed twice", dep.Name)
		}
	}
	return ""
}

func isNull(n *yaml.Node) bool {
	return n.Kind == yaml.ScalarNode && n.Tag == "!!null"
}

var yamlLine = regexp.MustCompile(`line (\d+)`)

func yamlErrorLine(err error) int {
	if m := yamlLine.FindStringSubmatch(err.Error()); m != nil {
		var line int
		fmt.Sscanf(m[1], "%d", &line)
		return line
	}
	return 0
}

func cleanYAMLError(err error) string {
	message := err.Error()
	message = strings.TrimPrefix(message, "yaml: ")
	message = yamlLine.ReplaceAllString(message, "")
	return "invalid YAML: " + strings.TrimSpace(strings.Trim(message, ": "))
}
