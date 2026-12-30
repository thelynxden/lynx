package config

import (
	"regexp"
	"slices"
	"strings"
)

// Suggestion is something that can be written at a place of a build file.
type Suggestion struct {
	Label string `json:"label"`
	// Kind is "setting", "block", "keyword", "value", "name", or "version".
	Kind   string `json:"kind"`
	Detail string `json:"detail,omitempty"`
	// Insert is what to write instead of the label, as an editor's snippet.
	Insert string `json:"insert,omitempty"`
}

// about says what each setting is for, in editors.
var about = map[string]string{
	"project":               "The package's name, version, and description",
	"project.name":          "The package's name",
	"project.version":       "Its semantic version, such as 1.0.0",
	"project.description":   "What it is, in a sentence",
	"project.license":       "Its license, such as MIT",
	"project.repository":    "The https:// address of its source code",
	"project.keywords":      "Up to 5 topics for the registry",
	"compiler":              "How the program is compiled",
	"compiler.target":       "What to build for: native",
	"compiler.optimization": "debug checks integer overflow; release is fast",
	"compiler.output":       "The directory for the program, which `den clean` deletes",
	"source":                "Where the source code is",
	"source.entry":          "The module with `main`, or a library's main module",
	"source.directories":    "The source directories",
	"storage":               "Where Den keeps packages and caches",
	"storage.mode":          "global for all projects together, project for this one alone",
	"storage.directory":     "The directory for `project` storage",
	"build":                 "Options for every build",
	"build.clean":           "Build everything each time",
	"build.debugSymbols":    "Has no effect yet",
	"build.warnings":        "Show the compiler's warnings",
	"build.parallel":        "Has no effect yet",
	"output":                "What the build makes",
	"output.type":           "executable, or library for a package",
	"output.name":           "The program's name, without .exe",
	"dependencies":          "The packages this project uses",
}

var taskSettings = []Suggestion{
	{Label: "description", Kind: "setting", Detail: "What the task does, for `den tasks`", Insert: `description = "$0"`},
	{Label: "before", Kind: "setting", Detail: "Run the task in every build", Insert: "before = build"},
	{Label: "after", Kind: "setting", Detail: "The tasks that finish first", Insert: "after = [$0]"},
	{Label: "inputs", Kind: "setting", Detail: "Files the task reads: it is skipped while they are the same", Insert: `inputs = ["$0"]`},
	{Label: "outputs", Kind: "setting", Detail: "Files the task writes", Insert: `outputs = ["$0"]`},
	{Label: "run", Kind: "keyword", Detail: "The task's code, in Lynx", Insert: "run {\n    $0\n}"},
}

var keywords = []Suggestion{
	{Label: "task", Kind: "keyword", Detail: "Code that a build or `den task` runs", Insert: "task ${1:name} {\n    run {\n        $0\n    }\n}"},
	{Label: "profile", Kind: "keyword", Detail: "Settings for `--profile`", Insert: "profile ${1:release} {\n    $0\n}"},
	{Label: "when", Kind: "keyword", Detail: "Settings for one system", Insert: "when os == \"${1|windows,macos,linux|}\" {\n    $0\n}"},
	{Label: "let", Kind: "keyword", Detail: "A name for a value", Insert: "let ${1:name} = $0"},
	{Label: "include", Kind: "keyword", Detail: "The settings of another file", Insert: "include \"$0\""},
	{Label: "import", Kind: "keyword", Detail: "A Lynx module, for the code of tasks", Insert: "import { $0 } from \"$1\";"},
}

// SuggestLynxb lists what can be written at an offset of a build file, which need not be
// complete. `versions` finds the versions of a package.
func SuggestLynxb(text string, offset int, versions func(name string) []string) []Suggestion {
	before := text[:max(0, min(offset, len(text)))]
	blocks, start, inText, ok := openBlocks(before)
	if !ok {
		return nil
	}
	line := strings.TrimLeft(before[start:], " \t")
	inner := ""
	if len(blocks) > 0 {
		inner = blocks[len(blocks)-1]
	}
	if inner == "run" {
		return nil
	}
	path := ""
	inTask := false
	for _, block := range blocks {
		word, _, _ := strings.Cut(block, " ")
		switch word {
		case "task":
			inTask = true
		case "when", "profile":
		default:
			path += block + "."
		}
	}
	if m := versionText.FindStringSubmatch(path + line); m != nil && inText {
		var found []Suggestion
		for _, version := range versions(m[1]) {
			found = append(found, Suggestion{Label: version, Kind: "version"})
		}
		return found
	}
	if m := systemText.FindStringSubmatch(line); m != nil && inText {
		return values(platformNames[m[1]]...)
	}
	if inText {
		return nil
	}
	if strings.HasPrefix(line, "when ") {
		return append(names("os", "arch"), letNames(text)...)
	}
	if name, value, ok := strings.Cut(line, "="); ok {
		if strings.Contains(value, `"`) && !strings.HasSuffix(strings.TrimSpace(value), "??") {
			return nil // the value is complete
		}
		name = strings.TrimSpace(strings.TrimSuffix(strings.TrimSpace(name), "+"))
		return suggestValues(text, path+name, inTask)
	}
	switch {
	case inTask:
		return taskSettings
	case path == "dependencies.":
		return []Suggestion{{Label: "name = version", Kind: "setting", Detail: "A package from the registry", Insert: "${1:name} = \"$0\""}}
	}
	return suggestSettings(path, line, len(blocks) == 0)
}

var (
	versionText = regexp.MustCompile(`^dependencies\.([a-z][a-z0-9_-]*)\s*=\s*"[^"]*$`)
	systemText  = regexp.MustCompile(`\b(os|arch)\s*[=!]=\s*"[^"]*$`)
	letLine     = regexp.MustCompile(`(?m)^[ \t]*let[ \t]+([A-Za-z_][A-Za-z0-9_]*)[ \t]*=`)
	taskLine    = regexp.MustCompile(`(?m)^[ \t]*task[ \t]+([A-Za-z_][A-Za-z0-9_-]*)[ \t]*\{`)
)

func values(labels ...string) []Suggestion { return suggestions("value", labels) }
func names(labels ...string) []Suggestion  { return suggestions("name", labels) }

func suggestions(kind string, labels []string) []Suggestion {
	var all []Suggestion
	for _, label := range labels {
		all = append(all, Suggestion{Label: label, Kind: kind})
	}
	return all
}

func letNames(text string) []Suggestion {
	var all []string
	for _, m := range letLine.FindAllStringSubmatch(text, -1) {
		all = append(all, m[1])
	}
	return names(all...)
}

func suggestValues(text, path string, inTask bool) []Suggestion {
	if inTask {
		switch path {
		case "before":
			return values("build")
		case "after":
			all := []string{"build"}
			for _, m := range taskLine.FindAllStringSubmatch(text, -1) {
				all = append(all, m[1])
			}
			return names(all...)
		}
	}
	if strings.HasPrefix(path, "dependencies.") {
		return []Suggestion{
			{Label: "path", Kind: "keyword", Detail: "A directory next to this one", Insert: `path("$0")`},
			{Label: "git", Kind: "keyword", Detail: "A git repository", Insert: `git("$1", tag = "$0")`},
		}
	}
	setting, known := settings[path]
	switch {
	case known && setting.kind == isChoice:
		return values(setting.choices...)
	case known && setting.kind == isBoolean:
		return values("true", "false")
	}
	all := []Suggestion{}
	if !isFixed(path) {
		all = append(all, letNames(text)...)
		all = append(all, Suggestion{Label: "env", Kind: "keyword", Detail: "An environment variable", Insert: `env("$1") ?? "$0"`})
	}
	return append(all, names("project.name", "project.version")...)
}

// suggestSettings lists the blocks and settings after `path`, which is "" or ends with a dot.
// `line` can have more of the path.
func suggestSettings(path, line string, topLevel bool) []Suggestion {
	if i := strings.LastIndexByte(line, '.'); i >= 0 {
		path += line[:i+1]
	}
	var all []Suggestion
	seen := map[string]bool{}
	paths := []string{"dependencies."}
	for name := range settings {
		paths = append(paths, name)
	}
	slices.Sort(paths)
	for _, name := range paths {
		rest, ok := strings.CutPrefix(name, path)
		if !ok || rest == "" {
			continue
		}
		label, _, isBlock := strings.Cut(rest, ".")
		if seen[label] {
			continue
		}
		seen[label] = true
		s := Suggestion{Label: label, Kind: "setting", Detail: about[path+label]}
		if isBlock {
			s.Kind, s.Insert = "block", label+" {\n    $0\n}"
		} else {
			switch settings[name].kind {
			case isText, isPath:
				s.Insert = label + ` = "$0"`
			case isTextList, isPathList:
				s.Insert = label + ` = ["$0"]`
			default:
				s.Insert = label + " = $0"
			}
		}
		all = append(all, s)
	}
	if topLevel && path == "" {
		all = append(all, keywords...)
	}
	return all
}

// openBlocks are the blocks that are open at the end of `text`, by what is before their
// `{`, where the last statement or line starts, and whether the end is inside quotes. It is
// not ok inside a comment.
func openBlocks(text string) (blocks []string, start int, inText, ok bool) {
	for i := 0; i < len(text); i++ {
		switch c := text[i]; {
		case strings.HasPrefix(text[i:], "//"):
			end := strings.IndexByte(text[i:], '\n')
			if end < 0 {
				return nil, 0, false, false
			}
			i += end
			start = i + 1
		case strings.HasPrefix(text[i:], "/*"):
			end := strings.Index(text[i+2:], "*/")
			if end < 0 {
				return nil, 0, false, false
			}
			i += end + 3
		case c == '"' || c == '\'' && slices.Contains(blocks, "run"):
			end := i + 1
			for end < len(text) && text[end] != c && text[end] != '\n' {
				if text[end] == '\\' {
					end++
				}
				end++
			}
			if end >= len(text) {
				return blocks, start, true, true
			}
			i = end
		case c == '\n':
			start = i + 1
		case c == '{':
			name := strings.Join(strings.Fields(text[start:i]), " ")
			if slices.Contains(blocks, "run") {
				name = "run"
			}
			blocks = append(blocks, name)
			start = i + 1
		case c == '}':
			if len(blocks) > 0 {
				blocks = blocks[:len(blocks)-1]
			}
			start = i + 1
		}
	}
	return blocks, start, false, true
}
