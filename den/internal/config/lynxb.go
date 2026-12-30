package config

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"strings"
)

// LynxbName is the name of the build file (Specification §24.3).
const LynxbName = "project.lynxb"

// BuildFile is an evaluated project.lynxb.
type BuildFile struct {
	Config *Config
	Tasks  []FileTask
	// Profiles are the names of the profiles, in the file's order.
	Profiles []string
	// Imports are the `import`s, for the code of the tasks.
	Imports []Code
	// Lets are the `let` values, which the code of the tasks can use.
	Lets []Let
}

// Let is a `let` of a build file: a string, Number, bool, or []string.
type Let struct {
	Name  string
	Value any
	// Line and Column are 0 for one from an included file.
	Line, Column int
}

// Number is a whole number, as its digits.
type Number string

// FileTask is a `task` of a build file.
type FileTask struct {
	Name        string
	Description string
	// BeforeBuild runs the task in every build.
	BeforeBuild bool
	// After names the tasks that finish first; `build` is the project's own build.
	After           []string
	Inputs, Outputs []string
	// Run is the task's code, nil for a task that only runs others.
	Run          *Code
	Line, Column int
}

// BuildOptions is what a build file can depend on.
type BuildOptions struct {
	// Profile is the profile to apply, or "".
	Profile string
	// OS and Arch are the build's target, as `when` names them.
	OS, Arch string
	// Env reads an environment variable.
	Env func(name string) (string, bool)
}

var (
	systems       = map[string]string{"windows": "windows", "darwin": "macos", "linux": "linux"}
	architectures = map[string]string{"amd64": "x86_64", "arm64": "aarch64"}
)

// platformNames are what `os` and `arch` can be.
var platformNames = map[string][]string{"os": {"windows", "macos", "linux"}, "arch": {"x86_64", "aarch64"}}

// HostOptions are the options for a build on and for this computer.
func HostOptions(profile string) BuildOptions {
	return BuildOptions{Profile: profile, OS: systems[runtime.GOOS], Arch: architectures[runtime.GOARCH], Env: os.LookupEnv}
}

type settingKind int

const (
	isText settingKind = iota
	isPath
	isBoolean
	isChoice
	isTextList
	isPathList
)

type settingType struct {
	kind settingKind
	// choices are the values of a choice; the configuration has them in PascalCase.
	choices []string
}

// settings are the settings a build file has, besides `dependencies`.
var settings = map[string]settingType{
	"project.name":          {kind: isText},
	"project.version":       {kind: isText},
	"project.description":   {kind: isText},
	"project.license":       {kind: isText},
	"project.repository":    {kind: isText},
	"project.keywords":      {kind: isTextList},
	"compiler.target":       {kind: isChoice, choices: []string{"native"}},
	"compiler.optimization": {kind: isChoice, choices: []string{"debug", "release"}},
	"compiler.output":       {kind: isPath},
	"source.entry":          {kind: isPath},
	"source.directories":    {kind: isPathList},
	"storage.mode":          {kind: isChoice, choices: []string{"global", "project"}},
	"storage.directory":     {kind: isPath},
	"build.clean":           {kind: isBoolean},
	"build.debugSymbols":    {kind: isBoolean},
	"build.warnings":        {kind: isBoolean},
	"build.parallel":        {kind: isBoolean},
	"output.type":           {kind: isChoice, choices: []string{"executable", "library"}},
	"output.name":           {kind: isText},
}

// isFixed says whether a setting is one that other tools, and the projects that use this
// one, read without evaluating the build file.
func isFixed(path string) bool {
	section, _, _ := strings.Cut(path, ".")
	return section == "project" || section == "dependencies" || section == "source" || path == "output.type"
}

// fixedOnly names those settings in errors.
const fixedOnly = "`project`, `dependencies`, `source`, and `output.type` are read without evaluating the build file"

// maxText and maxItems limit values, which could otherwise double with every line of a
// package's build file.
const (
	maxText  = 1 << 16
	maxItems = 1000
)

type evaluator struct {
	options BuildOptions
	// fixed evaluates the fixed settings only.
	fixed bool
	cfg   *Config
	// values has every setting that is known, as string, bool, or []string.
	values map[string]any
	lets   map[string]any
	// including are the files being included, to find a file that includes itself.
	including []string
	profiles  []profileStatement
	// profileFiles are the files the profiles are in.
	profileFiles []string
	file         BuildFile
}

// LoadBuildFile reads and evaluates the build file at `path`.
func LoadBuildFile(path string, options BuildOptions) (*BuildFile, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, err
	}
	return ParseBuildFile(path, data, options)
}

// LoadPackage reads the configuration of a dependency in `dir`, from its project.lynxb or
// its lynx.yaml, without evaluating or running anything.
func LoadPackage(dir string) (*Config, error) {
	path := filepath.Join(dir, LynxbName)
	data, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return Load(dir)
	}
	if err != nil {
		return nil, err
	}
	return ParseFixed(path, data)
}

// ParseBuildFile evaluates the content of a build file; `path` names it in errors, and
// included files are relative to it.
func ParseBuildFile(path string, data []byte, options BuildOptions) (*BuildFile, error) {
	return evaluate(path, data, &evaluator{options: options})
}

// ParseFixed reads only the fixed settings, for a dependency: its build file may depend on
// files and variables that are not here, and nothing of it is evaluated.
func ParseFixed(path string, data []byte) (*Config, error) {
	file, err := evaluate(path, data, &evaluator{fixed: true})
	if err != nil {
		return nil, err
	}
	return file.Config, nil
}

func evaluate(path string, data []byte, e *evaluator) (file *BuildFile, err error) {
	statements, err := parseLynxb(path, data)
	if err != nil {
		return nil, err
	}
	defer recoverError(&err)
	e.cfg = defaults()
	e.values = map[string]any{
		"compiler.target": "native", "compiler.optimization": "debug", "compiler.output": e.cfg.Compiler.Output,
		"source.entry": e.cfg.Source.Entry, "source.directories": e.cfg.Source.Directories,
		"storage.mode": "global", "output.type": "executable",
		"build.clean": e.cfg.Build.Clean, "build.debugSymbols": e.cfg.Build.DebugSymbols,
		"build.warnings": e.cfg.Build.Warnings, "build.parallel": e.cfg.Build.Parallel,
	}
	e.lets = map[string]any{}
	e.including = []string{filepath.Clean(path)}
	e.run(path, statements)
	if !e.fixed {
		e.applyProfile(path)
		e.checkTasks(path)
	}
	for _, name := range []string{"project.name", "project.version"} {
		if _, ok := e.values[name]; !ok {
			return nil, &Error{File: path, Message: fmt.Sprintf("`%s` is required", name)}
		}
	}
	e.fill()
	if err := e.cfg.finish(path, 0); err != nil {
		return nil, err
	}
	e.file.Config = e.cfg
	return &e.file, nil
}

func (e *evaluator) run(file string, statements []any) {
	for _, statement := range statements {
		if setting, ok := statement.(settingStatement); ok {
			if !e.fixed || isFixed(setting.path) {
				e.set(file, setting)
			}
			continue
		}
		if e.fixed {
			continue
		}
		included := len(e.including) > 1
		switch s := statement.(type) {
		case letStatement:
			if _, ok := e.lets[s.name]; ok {
				fail(file, s.at, "`%s` already has a value", s.name)
			}
			if s.name == "os" || s.name == "arch" {
				fail(file, s.at, "`%s` is the build's own; use another name", s.name)
			}
			if strings.Contains(s.name, "-") || slices.Contains(lynxKeywords, s.name) {
				fail(file, s.at, "`%s` cannot be a `let` name: tasks use it as a variable of Lynx", s.name)
			}
			e.lets[s.name] = e.value(file, s.value, false)
			let := Let{Name: s.name, Value: e.lets[s.name]}
			if !included {
				let.Line, let.Column = s.at.line, s.at.column
			}
			e.file.Lets = append(e.file.Lets, let)
		case includeStatement:
			e.include(file, s)
		case whenStatement:
			e.checkNames(file, s.body)
			if e.holds(file, &s.condition) {
				e.run(file, s.body)
			}
		case profileStatement:
			e.checkNames(file, s.body)
			e.profiles = append(e.profiles, s)
			if !slices.Contains(e.file.Profiles, s.name) {
				e.file.Profiles = append(e.file.Profiles, s.name)
			}
			e.profileFiles = append(e.profileFiles, file)
		case taskStatement:
			if included {
				fail(file, s.at, "an included file cannot have tasks, only settings")
			}
			e.task(file, s)
		case importStatement:
			if included {
				fail(file, position{s.code.Line, s.code.Column}, "an included file cannot import modules, only have settings")
			}
			e.file.Imports = append(e.file.Imports, s.code)
		}
	}
}

// checkNames finds unknown settings in a `when` or a profile, also when it does not apply.
func (e *evaluator) checkNames(file string, statements []any) {
	for _, statement := range statements {
		switch s := statement.(type) {
		case settingStatement:
			if _, ok := settings[s.path]; !ok {
				fail(file, s.at, "unknown setting `%s`%s", s.path, suggestSetting(s.path))
			}
		case whenStatement:
			e.checkNames(file, s.body)
		}
	}
}

func (e *evaluator) include(file string, s includeStatement) {
	path := filepath.Clean(filepath.Join(filepath.Dir(file), filepath.FromSlash(s.path)))
	if !isRelative(s.path) {
		fail(file, s.at, "an included file must be relative to this one, not %q", s.path)
	}
	if slices.Contains(e.including, path) {
		fail(file, s.at, "%q includes itself", s.path)
	}
	data, err := os.ReadFile(path)
	if err != nil {
		// Without the path, which the message has as it is written.
		if inner := new(fs.PathError); errors.As(err, &inner) {
			err = inner.Err
		}
		fail(file, s.at, "cannot read %q: %v", s.path, err)
	}
	statements, err := parseLynxb(path, data)
	if err != nil {
		panic(err)
	}
	e.including = append(e.including, path)
	e.run(path, statements)
	e.including = e.including[:len(e.including)-1]
}

// applyProfile runs the chosen profile's settings, after all others.
func (e *evaluator) applyProfile(path string) {
	if e.options.Profile == "" {
		return
	}
	found := false
	var names []string
	for i, profile := range e.profiles {
		names = append(names, profile.name)
		if profile.name == e.options.Profile {
			found = true
			e.run(e.profileFiles[i], profile.body)
		}
	}
	if !found {
		fail(path, position{}, "there is no profile `%s`%s", e.options.Profile, suggestion(e.options.Profile, names))
	}
}

func (e *evaluator) set(file string, s settingStatement) {
	if len(e.including) > 1 && isFixed(s.path) {
		fail(file, s.at, "`%s` cannot be set in an included file: %s", s.path, fixedOnly)
	}
	if name, ok := strings.CutPrefix(s.path, "dependencies."); ok {
		e.dependency(file, name, s)
		return
	}
	setting, ok := settings[s.path]
	if !ok {
		fail(file, s.at, "unknown setting `%s`%s", s.path, suggestSetting(s.path))
	}
	fixed := isFixed(s.path)
	list := setting.kind == isTextList || setting.kind == isPathList
	if s.add && !list {
		fail(file, s.at, "`+=` is for lists, and `%s` is not one", s.path)
	}
	at := s.value.pos()
	// An unquoted choice is not a name to look up.
	if name, ok := s.value.(nameValue); ok && setting.kind == isChoice && slices.Contains(setting.choices, name.name) {
		e.values[s.path] = name.name
		return
	}
	if name, ok := s.value.(nameValue); ok && setting.kind == isChoice && !e.known(name.name) {
		fail(file, at, "`%s` must be %s, not `%s`%s", s.path, orList(setting.choices), name.name, suggestion(name.name, setting.choices))
	}
	value := e.value(file, s.value, fixed)
	switch setting.kind {
	case isBoolean:
		if _, ok := value.(bool); !ok {
			fail(file, at, "`%s` must be `true` or `false`", s.path)
		}
	case isTextList, isPathList:
		items, ok := value.([]string)
		if !ok {
			fail(file, at, "`%s` must be a list, such as [\"one\", \"two\"]", s.path)
		}
		if s.add {
			earlier, _ := e.values[s.path].([]string)
			items = append(slices.Clone(earlier), items...)
			if len(items) > maxItems {
				fail(file, at, "`%s` is too long", s.path)
			}
		}
		if setting.kind == isPathList {
			for _, item := range items {
				e.checkPath(file, at, s.path, item)
			}
		}
		value = items
	default:
		text, ok := value.(string)
		if !ok {
			fail(file, at, "`%s` must be text in quotes", s.path)
		}
		if setting.kind == isPath {
			e.checkPath(file, at, s.path, text)
		}
		if setting.kind == isChoice && !slices.Contains(setting.choices, text) {
			fail(file, at, "`%s` must be %s, not `%s`%s", s.path, orList(setting.choices), text, suggestion(text, setting.choices))
		}
	}
	if message := checkSetting(s.path, value); message != "" {
		fail(file, at, "%s", message)
	}
	e.values[s.path] = value
}

func (e *evaluator) checkPath(file string, at position, setting, path string) {
	if !isRelative(path) {
		fail(file, at, "`%s` must be relative to the project, not %q", setting, path)
	}
}

// checkSetting is what a setting needs beyond its type, or "".
func checkSetting(path string, value any) string {
	switch text, _ := value.(string); path {
	case "project.name":
		if !PackageName.MatchString(strings.ToLower(text)) {
			return fmt.Sprintf("`project.name` %q must start with a letter and contain only letters, digits, `-`, and `_`", text)
		}
	case "project.version":
		if !ValidVersion(text) {
			return fmt.Sprintf("`project.version` %q is not a version like 1.0.0", text)
		}
	case "project.repository":
		if !strings.HasPrefix(text, "https://") {
			return "`project.repository` must be an https:// address"
		}
	case "project.keywords":
		words := value.([]string)
		for _, word := range words {
			if !keyword.MatchString(word) {
				return fmt.Sprintf("`%s` is not a keyword: use 2 to 24 lowercase letters, digits and `-`", word)
			}
		}
		if len(words) > 5 {
			return "a package has at most 5 keywords"
		}
	}
	return ""
}

func (e *evaluator) dependency(file, name string, s settingStatement) {
	at := s.value.pos()
	if s.add {
		fail(file, s.at, "a dependency is set with `=`")
	}
	dep := Dependency{Name: name, Line: s.at.line}
	text := func(v value) string {
		if text, ok := e.value(file, v, true).(string); ok && text != "" {
			return text
		}
		fail(file, v.pos(), "dependency `%s` needs text in quotes here", name)
		return ""
	}
	if source, ok := s.value.(sourceValue); !ok {
		dep.Version = text(s.value)
		if !ValidVersion(dep.Version) {
			fail(file, at, "dependency `%s`: %q is not a version like 1.0.0", name, dep.Version)
		}
	} else if source.kind == "path" {
		dep.Path = text(source.argument)
	} else {
		dep.Git = text(source.argument)
		if (source.tag == nil) == (source.commit == nil) {
			fail(file, at, "git dependency `%s` needs exactly one of `tag` and `commit`", name)
		}
		if source.tag != nil {
			dep.Tag = text(source.tag)
		} else {
			dep.Commit = text(source.commit)
		}
	}
	if message := checkDependency(dep, e.cfg.Dependencies); message != "" {
		fail(file, s.at, "%s", message)
	}
	e.cfg.Dependencies = append(e.cfg.Dependencies, dep)
}

// known says whether a name has a value.
func (e *evaluator) known(name string) bool {
	_, isLet := e.lets[name]
	_, isSetting := settings[name]
	return isLet || isSetting || name == "os" || name == "arch"
}

// value evaluates a value to a string, Number, bool, or []string. `fixed`
// allows only what is known without evaluating the build file.
func (e *evaluator) value(file string, v value, fixed bool) any {
	switch v := v.(type) {
	case textValue:
		var text strings.Builder
		for _, part := range v.parts {
			if piece, ok := part.(string); ok {
				text.WriteString(piece)
				continue
			}
			inner := part.(value)
			switch value := e.value(file, inner, fixed).(type) {
			case []string:
				fail(file, inner.pos(), "a list cannot be part of text")
			default:
				fmt.Fprint(&text, value)
			}
			if text.Len() > maxText {
				fail(file, v.at, "this text is too long")
			}
		}
		return text.String()
	case numberValue:
		if _, err := strconv.ParseInt(v.text, 10, 64); err != nil {
			fail(file, v.at, "%s is too large", v.text)
		}
		return Number(v.text)
	case boolValue:
		return v.is
	case listValue:
		items := []string{}
		for _, item := range v.items {
			text, ok := e.value(file, item, fixed).(string)
			if !ok {
				fail(file, item.pos(), "a list has text in quotes")
			}
			items = append(items, text)
		}
		return items
	case envValue:
		if fixed {
			fail(file, v.at, "`env` cannot be used here: %s", fixedOnly)
		}
		if text, ok := e.options.Env(v.name); ok {
			return text
		}
		if v.fallback == nil {
			fail(file, v.at, "the environment variable %s is not set; `env(\"%s\") ?? \"...\"` gives a value for that case", v.name, v.name)
		}
		return e.value(file, v.fallback, fixed)
	case nameValue:
		return e.lookUp(file, v, fixed)
	case sourceValue:
		fail(file, v.at, "`%s(...)` is only for dependencies", v.kind)
	}
	panic("unreachable")
}

func (e *evaluator) lookUp(file string, v nameValue, fixed bool) any {
	if fixed && !isFixed(v.name) {
		if e.known(v.name) || e.fixed {
			fail(file, v.at, "`%s` cannot be used here: %s", v.name, fixedOnly)
		}
	}
	switch v.name {
	case "os":
		return e.options.OS
	case "arch":
		return e.options.Arch
	}
	if value, ok := e.lets[v.name]; ok {
		return value
	}
	if value, ok := e.values[v.name]; ok {
		return value
	}
	if _, ok := settings[v.name]; ok {
		fail(file, v.at, "`%s` is not set before this line", v.name)
	}
	names := []string{"os", "arch"}
	for name := range e.lets {
		names = append(names, name)
	}
	for name := range settings {
		names = append(names, name)
	}
	fail(file, v.at, "unknown name `%s`%s; text needs quotes", v.name, suggestion(v.name, names))
	return nil
}

func (e *evaluator) holds(file string, c *condition) bool {
	switch c.operator {
	case "&&":
		// Both sides, so that a mistake in either is found on every computer.
		first, rest := e.holds(file, c.first), e.holds(file, c.rest)
		return first && rest
	case "||":
		first, rest := e.holds(file, c.first), e.holds(file, c.rest)
		return first || rest
	}
	left, right := e.value(file, c.left, false), e.value(file, c.right, false)
	for _, side := range [][2]value{{c.left, c.right}, {c.right, c.left}} {
		name, ok := side[0].(nameValue)
		if !ok {
			continue
		}
		names := platformNames[name.name]
		if text, ok := e.value(file, side[1], false).(string); ok && names != nil && !slices.Contains(names, text) {
			fail(file, side[1].pos(), "`%s` is %s, never %q", name.name, orList(names), text)
		}
	}
	if _, ok := left.([]string); ok {
		fail(file, c.left.pos(), "a list cannot be compared")
	}
	if _, ok := right.([]string); ok {
		fail(file, c.right.pos(), "a list cannot be compared")
	}
	return (fmt.Sprint(left) == fmt.Sprint(right)) == (c.operator == "==")
}

func (e *evaluator) task(file string, s taskStatement) {
	task := FileTask{Name: s.name, Run: s.run, Line: s.at.line, Column: s.at.column}
	if s.name == "build" {
		fail(file, s.at, "`build` is the project's own build; use another name")
	}
	for _, other := range e.file.Tasks {
		if other.Name == s.name {
			fail(file, s.at, "there are two tasks `%s` (the first on line %d)", s.name, other.Line)
		}
	}
	seen := map[string]bool{}
	for _, setting := range s.settings {
		at := setting.value.pos()
		if setting.add || seen[setting.path] {
			fail(file, setting.at, "`%s` is set twice in task `%s`", setting.path, s.name)
		}
		seen[setting.path] = true
		list := func() []string {
			items, ok := e.value(file, setting.value, false).([]string)
			if !ok {
				fail(file, at, "`%s` must be a list, such as [\"one\", \"two\"]", setting.path)
			}
			return items
		}
		paths := func() []string {
			items := list()
			for _, item := range items {
				e.checkPath(file, at, setting.path, item)
			}
			return items
		}
		switch setting.path {
		case "description":
			text, ok := e.value(file, setting.value, false).(string)
			if !ok {
				fail(file, at, "`description` must be text in quotes")
			}
			task.Description = text
		case "before":
			if name, ok := setting.value.(nameValue); !ok || name.name != "build" {
				fail(file, at, "`before` can only be `build`; `after` puts tasks in order")
			}
			task.BeforeBuild = true
		case "inputs":
			task.Inputs = paths()
		case "outputs":
			task.Outputs = paths()
		case "after":
			// Names of tasks, without quotes, as `build` is.
			names, ok := setting.value.(listValue)
			if !ok {
				fail(file, at, "`after` must be a list of tasks, such as [build]")
			}
			for _, item := range names.items {
				name, ok := item.(nameValue)
				if !ok {
					fail(file, item.pos(), "expected the name of a task, without quotes")
				}
				task.After = append(task.After, name.name)
			}
		default:
			known := []string{"description", "before", "after", "inputs", "outputs", "run"}
			fail(file, setting.at, "a task has no `%s`%s; it has %s", setting.path, suggestion(setting.path, known), orList(known))
		}
	}
	if task.Run == nil && len(task.After) == 0 {
		fail(file, s.at, "task `%s` does nothing: it needs `run` or `after`", s.name)
	}
	e.file.Tasks = append(e.file.Tasks, task)
}

// checkTasks checks the names in `after`, once all tasks are known.
func (e *evaluator) checkTasks(file string) {
	names := []string{"build"}
	for _, task := range e.file.Tasks {
		names = append(names, task.Name)
	}
	for _, task := range e.file.Tasks {
		at := position{task.Line, task.Column}
		for _, name := range task.After {
			switch {
			case !slices.Contains(names, name):
				fail(file, at, "task `%s` runs after `%s`, which is not a task%s", task.Name, name, suggestion(name, names))
			}
		}
	}
	// Cycles, with the build in between: it runs after every task with `before = build`.
	const visiting, done = 1, 2
	state := map[string]int{}
	var path []string
	var visit func(name string)
	visit = func(name string) {
		if state[name] == done {
			return
		}
		path = append(path, name)
		if state[name] == visiting {
			cycle := path[slices.Index(path, name):]
			at := position{}
			for _, task := range e.file.Tasks {
				if slices.Contains(cycle, task.Name) {
					at = position{task.Line, task.Column}
					break
				}
			}
			fail(file, at, "these tasks wait for each other: %s", strings.Join(cycle, " -> "))
		}
		state[name] = visiting
		for _, next := range e.file.RunsAfter(name) {
			visit(next)
		}
		path = path[:len(path)-1]
		state[name] = done
	}
	for _, name := range names {
		visit(name)
	}
}

// RunsAfter are the names of the tasks that finish before the task `name`; for `build`,
// those that belong to every build.
func (f *BuildFile) RunsAfter(name string) []string {
	var before []string
	for _, task := range f.Tasks {
		if task.Name == name {
			return task.After
		}
		if task.BeforeBuild {
			before = append(before, task.Name)
		}
	}
	return before
}

// Task finds a task by its name.
func (f *BuildFile) Task(name string) (FileTask, error) {
	names := []string{}
	for _, task := range f.Tasks {
		if task.Name == name {
			return task, nil
		}
		names = append(names, task.Name)
	}
	return FileTask{}, fmt.Errorf("%s has no task `%s`%s", LynxbName, name, suggestion(name, names))
}

// lynxKeywords are the reserved words of Specification §3.4, and its literals.
var lynxKeywords = strings.Fields(`abstract annotation as async await boolean break byte case catch
	character class continue default do double else enum export extends false final finally
	float for if implements import integer interface is isize long native new null private
	protected public return short static string struct super switch this throw true try ubyte
	uinteger ulong ushort usize var void while`)

// fill copies the values into the configuration.
func (e *evaluator) fill() {
	text := func(path string) string { s, _ := e.values[path].(string); return s }
	list := func(path string) []string { s, _ := e.values[path].([]string); return s }
	is := func(path string) bool { b, _ := e.values[path].(bool); return b }
	choice := func(path string) string { s := text(path); return strings.ToUpper(s[:1]) + s[1:] }
	cfg := e.cfg
	cfg.Project = Project{
		Name: text("project.name"), Version: text("project.version"), Description: text("project.description"),
		License: text("project.license"), Repository: text("project.repository"), Keywords: list("project.keywords"),
	}
	cfg.Compiler = Compiler{Target: choice("compiler.target"), Optimization: choice("compiler.optimization"), Output: text("compiler.output")}
	cfg.Source = Source{Entry: text("source.entry"), Directories: list("source.directories")}
	cfg.Storage = Storage{Mode: choice("storage.mode"), Directory: text("storage.directory")}
	cfg.Build = Build{
		Clean: is("build.clean"), DebugSymbols: is("build.debugSymbols"),
		Warnings: is("build.warnings"), Parallel: is("build.parallel"),
	}
	cfg.Output = Output{Type: choice("output.type"), Name: text("output.name")}
}

func suggestSetting(path string) string {
	names := make([]string, 0, len(settings))
	for name := range settings {
		names = append(names, name)
	}
	if hint := suggestion(path, names); hint != "" {
		return hint
	}
	// Nothing is close: the settings of the same block, if there is one.
	block, _, _ := strings.Cut(path, ".")
	var same []string
	for _, name := range names {
		if rest, ok := strings.CutPrefix(name, block+"."); ok {
			same = append(same, rest)
		}
	}
	if len(same) == 0 {
		return "; there are `project`, `dependencies`, `source`, `compiler`, `output`, `build`, and `storage`"
	}
	slices.Sort(same)
	return fmt.Sprintf("; `%s` has %s", block, orList(same))
}

// suggestion is "; did you mean `x`?" for the name that is closest, if one is close.
func suggestion(name string, known []string) string {
	known = slices.Clone(known)
	slices.Sort(known)
	best, distance := "", max(2, len(name)/4)+1
	for _, candidate := range known {
		if d := editDistance(strings.ToLower(name), strings.ToLower(candidate)); d < distance && d < len(candidate) {
			best, distance = candidate, d
		}
	}
	if best == "" {
		return ""
	}
	return fmt.Sprintf("; did you mean `%s`?", best)
}

func editDistance(a, b string) int {
	row := make([]int, len(b)+1)
	for j := range row {
		row[j] = j
	}
	for i := range len(a) {
		diagonal := row[0]
		row[0] = i + 1
		for j := range len(b) {
			cost := diagonal
			if a[i] != b[j] {
				cost++
			}
			diagonal = row[j+1]
			row[j+1] = min(cost, row[j]+1, row[j+1]+1)
		}
	}
	return row[len(b)]
}

// orList is "`a`, `b`, or `c`".
func orList(names []string) string {
	quoted := make([]string, len(names))
	for i, name := range names {
		quoted[i] = "`" + name + "`"
	}
	switch n := len(quoted); n {
	case 1:
		return quoted[0]
	case 2:
		return quoted[0] + " or " + quoted[1]
	default:
		return strings.Join(quoted[:n-1], ", ") + ", or " + quoted[n-1]
	}
}
