package config

import (
	"fmt"
	"reflect"
	"regexp"
	"slices"
	"strings"

	"go.yaml.in/yaml/v4"
)

// MigrateYAML writes the content of a lynx.yaml as a project.lynxb with the same settings,
// in the same order and with its comments.
func MigrateYAML(path string, data []byte) ([]byte, error) {
	old, err := Parse(path, data)
	if err != nil {
		return nil, err
	}
	var doc yaml.Node
	if err := yaml.Unmarshal(data, &doc); err != nil {
		return nil, err
	}
	m := &migration{}
	root := doc.Content[0]
	m.comments(doc.HeadComment, "")
	m.comments(root.HeadComment, "")
	for i := 0; i+1 < len(root.Content); i += 2 {
		m.section(root.Content[i], root.Content[i+1])
	}
	m.separate()
	m.comments(root.FootComment, "")
	m.comments(doc.FootComment, "")
	return m.finish(old, &doc)
}

// migration writes a build file.
type migration struct{ out strings.Builder }

func (m *migration) line(indent, text string) { m.out.WriteString(indent + text + "\n") }

// separate leaves a blank line before what comes next.
func (m *migration) separate() {
	if text := m.out.String(); text != "" && !strings.HasSuffix(text, "\n\n") {
		m.out.WriteString("\n")
	}
}

// comments writes YAML comments as the build file's, each on its line.
func (m *migration) comments(text, indent string) {
	for _, comment := range commentLines(text) {
		m.line(indent, strings.TrimRight("// "+comment, " "))
	}
}

func commentLines(text string) []string {
	var lines []string
	for line := range strings.SplitSeq(text, "\n") {
		if line = strings.TrimSpace(line); line != "" {
			lines = append(lines, strings.TrimSpace(strings.TrimLeft(line, "#")))
		}
	}
	return lines
}

// lineComment is the comment behind a value.
func lineComment(nodes ...*yaml.Node) string {
	for _, node := range nodes {
		if lines := commentLines(node.LineComment); len(lines) > 0 {
			return " // " + strings.Join(lines, " ")
		}
	}
	return ""
}

func (m *migration) section(key, content *yaml.Node) {
	m.separate()
	m.comments(key.HeadComment, "")
	m.comments(content.HeadComment, "")
	if !isNull(content) && len(content.Content) > 0 {
		m.line("", lowerFirst(key.Value)+" {"+lineComment(key, content))
		if key.Value == "Dependencies" {
			for _, item := range content.Content {
				m.dependency(item)
			}
		} else {
			for i := 0; i+1 < len(content.Content); i += 2 {
				m.setting(key.Value, content.Content[i], content.Content[i+1])
			}
		}
		m.line("", "}")
	}
	m.comments(content.FootComment, "")
	m.comments(key.FootComment, "")
}

func (m *migration) setting(section string, key, value *yaml.Node) {
	const indent = "    "
	m.comments(key.HeadComment, indent)
	name := lowerFirst(key.Value)
	text := ""
	switch setting := settings[lowerFirst(section)+"."+name]; {
	case isNull(value):
		// `null` is the default.
	case setting.kind == isTextList || setting.kind == isPathList:
		items := make([]string, len(value.Content))
		for i, item := range value.Content {
			m.comments(item.HeadComment, indent)
			m.comments(item.LineComment, indent)
			m.comments(item.FootComment, indent)
			items[i] = quoted(item.Value)
		}
		text = "[" + strings.Join(items, ", ") + "]"
	case setting.kind == isBoolean || setting.kind == isChoice:
		text = strings.ToLower(value.Value)
	default:
		text = quoted(value.Value)
	}
	if text != "" {
		m.line(indent, name+" = "+text+lineComment(value, key))
	}
	m.comments(value.FootComment, indent)
	m.comments(key.FootComment, indent)
}

func (m *migration) dependency(item *yaml.Node) {
	const indent = "    "
	m.comments(item.HeadComment, indent)
	var dep Dependency
	var behind []string
	for i := 0; i+1 < len(item.Content); i += 2 {
		key, value := item.Content[i], item.Content[i+1]
		m.comments(key.HeadComment, indent)
		for _, node := range []*yaml.Node{key, value} {
			behind = append(behind, commentLines(node.LineComment)...)
		}
		switch key.Value {
		case "Name":
			dep.Name = value.Value
		case "Version":
			dep.Version = value.Value
		case "Path":
			dep.Path = value.Value
		case "Git":
			dep.Git = value.Value
		case "Tag":
			dep.Tag = value.Value
		case "Commit":
			dep.Commit = value.Value
		}
	}
	behind = append(behind, commentLines(item.LineComment)...)
	text := dep.Name + " = " + dependencyText(dep)
	if len(behind) > 0 {
		text += " // " + strings.Join(behind, "; ")
	}
	m.line(indent, text)
	for i := 0; i+1 < len(item.Content); i += 2 {
		m.comments(item.Content[i].FootComment, indent)
		m.comments(item.Content[i+1].FootComment, indent)
	}
	m.comments(item.FootComment, indent)
}

// finish checks that nothing was lost: the settings are the same, and comments that had no
// place come at the end.
func (m *migration) finish(old *Config, doc *yaml.Node) ([]byte, error) {
	if doc != nil {
		written := m.out.String()
		var lost []string
		var visit func(node *yaml.Node)
		visit = func(node *yaml.Node) {
			for _, text := range []string{node.HeadComment, node.LineComment, node.FootComment} {
				for _, comment := range commentLines(text) {
					if !strings.Contains(written, comment) && !slices.Contains(lost, comment) {
						lost = append(lost, comment)
					}
				}
			}
			for _, child := range node.Content {
				visit(child)
			}
		}
		visit(doc)
		if len(lost) > 0 {
			m.separate()
			for _, comment := range lost {
				m.line("", "// "+comment)
			}
		}
	}
	text := strings.TrimRight(m.out.String(), "\n") + "\n"
	file, err := ParseBuildFile(LynxbName, []byte(text), HostOptions(""))
	if err != nil {
		return nil, fmt.Errorf("the settings cannot be written as %s: %w", LynxbName, err)
	}
	if !reflect.DeepEqual(sameForm(old), sameForm(file.Config)) {
		return nil, fmt.Errorf("the settings would change in %s; please report this as a bug in Den", LynxbName)
	}
	return []byte(text), nil
}

// sameForm is a configuration without the lines its dependencies are on, and without the
// difference between an empty list and none.
func sameForm(cfg *Config) Config {
	c := *cfg
	c.Dependencies = append([]Dependency{}, c.Dependencies...)
	for i := range c.Dependencies {
		c.Dependencies[i].Line = 0
	}
	c.Project.Keywords = append([]string{}, c.Project.Keywords...)
	c.Source.Directories = append([]string{}, c.Source.Directories...)
	return c
}

var notInNames = regexp.MustCompile(`[^A-Za-z0-9_-]+`)

// MigrateBuild writes the configuration that a lynx.build.lynx made as a project.lynxb. Its
// tasks are Lynx code in another form, which somebody has to move: until then, they stop
// the build and say so. `old` is the name that the build file has from now on.
func MigrateBuild(cfg *Config, tasks []Task, old string) ([]byte, error) {
	m := &migration{}
	defaults := defaults()
	block := func(name string, pairs ...string) {
		var lines []string
		for i := 0; i < len(pairs); i += 2 {
			if pairs[i+1] != "" {
				lines = append(lines, pairs[i]+" = "+pairs[i+1])
			}
		}
		if len(lines) == 0 {
			return
		}
		m.separate()
		m.line("", name+" {")
		for _, line := range lines {
			m.line("    ", line)
		}
		m.line("", "}")
	}
	// text and choice are "" for a value that is the default anyway.
	text := func(value, normal string) string {
		if value == normal {
			return ""
		}
		return quoted(value)
	}
	choice := func(value, normal string) string {
		if value == normal {
			return ""
		}
		return strings.ToLower(value)
	}
	block("project", "name", quoted(cfg.Project.Name), "version", quoted(cfg.Project.Version), "description", text(cfg.Project.Description, ""))
	block("compiler", "optimization", choice(cfg.Compiler.Optimization, defaults.Compiler.Optimization), "output", text(cfg.Compiler.Output, defaults.Compiler.Output))
	block("source", "entry", text(cfg.Source.Entry, defaults.Source.Entry))
	block("output", "type", choice(cfg.Output.Type, defaults.Output.Type), "name", text(cfg.Output.Name, cfg.Project.Name))
	var dependencies []string
	for _, dep := range cfg.Dependencies {
		dependencies = append(dependencies, dep.Name, dependencyText(dep))
	}
	block("dependencies", dependencies...)

	name := func(task string) string {
		task = strings.Trim(notInNames.ReplaceAllString(task, "-"), "-")
		if task == "" || !isNameStart(task[0]) || task == "build" {
			task = "task-" + task
		}
		return task
	}
	for _, task := range tasks {
		m.separate()
		m.line("", fmt.Sprintf("// TODO: move the code of the task %q from %s into `run`.", task.Name, old))
		m.line("", "task "+name(task.Name)+" {")
		m.line("    ", "before = build")
		if len(task.DependsOn) > 0 {
			after := make([]string, len(task.DependsOn))
			for i, other := range task.DependsOn {
				after[i] = name(other)
			}
			m.line("    ", "after = ["+strings.Join(after, ", ")+"]")
		}
		m.line("", "")
		m.line("    ", "run {")
		m.line("        ", `throw new Exception("the code of this task is still in `+old+`");`)
		m.line("    ", "}")
		m.line("", "}")
	}
	return m.finish(cfg, nil)
}

func lowerFirst(text string) string { return strings.ToLower(text[:1]) + text[1:] }
