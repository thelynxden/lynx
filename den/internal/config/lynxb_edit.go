package config

import (
	"bytes"
	"fmt"
	"strings"

	"go.yaml.in/yaml/v4"
)

// Lynxb is project.lynxb. Edits change the text of one dependency and leave everything else
// as it is.
var Lynxb = Format{LynxbName, addLynxb, removeLynxb, setVersionLynxb, func(path string, data []byte) (*Config, error) {
	file, err := ParseBuildFile(path, data, HostOptions(""))
	if err != nil {
		return nil, err
	}
	return file.Config, nil
}}

// lynxbText is the text of a build file with its statements, for an edit.
type lynxbText struct {
	*lynxbParser
	statements []any
	newline    string
}

func openLynxb(data []byte) (*lynxbText, error) {
	parser, statements, err := readLynxb(LynxbName, data)
	if err != nil {
		return nil, err
	}
	text := &lynxbText{parser, statements, "\n"}
	if strings.Contains(parser.data, "\r\n") {
		text.newline = "\r\n"
	}
	return text, nil
}

// dependency is the statement that sets the dependency `name`, or nil.
func (t *lynxbText) dependency(name string) *settingStatement {
	for _, statement := range t.statements {
		if s, ok := statement.(settingStatement); ok && s.path == "dependencies."+name {
			return &s
		}
	}
	return nil
}

func (t *lynxbText) replace(from, to int, text string) []byte {
	return []byte(t.data[:from] + text + t.data[to:])
}

func addLynxb(data []byte, dep Dependency) ([]byte, error) {
	t, err := openLynxb(data)
	if err != nil {
		return nil, err
	}
	if !PackageName.MatchString(dep.Name) {
		return nil, fmt.Errorf("%s", checkDependency(dep, nil))
	}
	value := dependencyText(dep)
	if existing := t.dependency(dep.Name); existing != nil {
		return t.replace(existing.valueFrom, existing.to, value), nil
	}
	for _, block := range t.blocks {
		if block.path != "dependencies" {
			continue
		}
		// On a line of its own before the `}`, with the block's indentation.
		content := strings.TrimRight(t.data[block.from:block.to], " \t\r\n")
		end := block.from + len(content)
		return t.replace(end, block.to, t.newline+t.indentation(block)+dep.Name+" = "+value+t.newline+t.lineIndentation(block.from)), nil
	}
	// After the last dependency that is set with a dot, or a new block after `project`.
	last := -1
	for _, statement := range t.statements {
		if s, ok := statement.(settingStatement); ok && strings.HasPrefix(s.path, "dependencies.") {
			last = s.to
		}
	}
	if last >= 0 {
		end := t.lineEnd(last)
		return t.replace(end, end, t.newline+"dependencies."+dep.Name+" = "+value), nil
	}
	block := "dependencies {" + t.newline + "    " + dep.Name + " = " + value + t.newline + "}"
	for _, project := range t.blocks {
		if project.path == "project" {
			end := t.lineEnd(project.to)
			return t.replace(end, end, t.newline+t.newline+block), nil
		}
	}
	content := strings.TrimRight(t.data, " \t\r\n")
	return []byte(content + t.newline + t.newline + block + t.newline), nil
}

func removeLynxb(data []byte, name string) ([]byte, error) {
	t, err := openLynxb(data)
	if err != nil {
		return nil, err
	}
	existing := t.dependency(name)
	if existing == nil {
		return nil, fmt.Errorf("%s has no dependency `%s`", LynxbName, name)
	}
	return t.removeLine(*existing), nil
}

// removeLine removes a statement with its line and the comment behind it, or only the
// statement when something else is on the line.
func (t *lynxbText) removeLine(existing settingStatement) []byte {
	start := strings.LastIndexByte(t.data[:existing.from], '\n') + 1
	end := t.lineEnd(existing.to)
	rest := strings.TrimSpace(t.data[existing.to:end])
	alone := strings.TrimSpace(t.data[start:existing.from]) == "" && (rest == "" || strings.HasPrefix(rest, "//"))
	if !alone {
		return t.replace(existing.from, existing.to, "")
	}
	if i := strings.IndexByte(t.data[end:], '\n'); i >= 0 {
		end += i + 1
	}
	return t.replace(start, end, "")
}

func setVersionLynxb(data []byte, name, version string) ([]byte, error) {
	t, err := openLynxb(data)
	if err != nil {
		return nil, err
	}
	existing := t.dependency(name)
	if existing == nil {
		return nil, fmt.Errorf("%s has no dependency `%s`", LynxbName, name)
	}
	if _, ok := existing.value.(sourceValue); ok {
		return nil, fmt.Errorf("dependency `%s` does not come from the registry", name)
	}
	return t.replace(existing.valueFrom, existing.to, quoted(version)), nil
}

// lineEnd is where the line of `at` ends, before its line break.
func (t *lynxbText) lineEnd(at int) int {
	i := strings.IndexByte(t.data[at:], '\n')
	if i < 0 {
		return len(t.data)
	}
	return at + len(strings.TrimSuffix(t.data[at:at+i], "\r"))
}

// lineIndentation is the indentation of the line of `at`.
func (t *lynxbText) lineIndentation(at int) string {
	line := t.data[strings.LastIndexByte(t.data[:at], '\n')+1:]
	return line[:len(line)-len(strings.TrimLeft(line, " \t"))]
}

// indentation is that of the block's last dependency that starts a line, or four spaces
// more than the block's.
func (t *lynxbText) indentation(block blockRange) string {
	found := t.lineIndentation(block.from) + "    "
	for _, statement := range t.statements {
		if s, ok := statement.(settingStatement); ok && block.from <= s.from && s.from < block.to {
			start := strings.LastIndexByte(t.data[:s.from], '\n') + 1
			if start > block.from && strings.TrimSpace(t.data[start:s.from]) == "" {
				found = t.data[start:s.from]
			}
		}
	}
	return found
}

// dependencyText is a dependency's value in a build file.
func dependencyText(dep Dependency) string {
	switch dep.Kind() {
	case "path":
		return "path(" + quoted(dep.Path) + ")"
	case "git":
		if dep.Tag != "" {
			return "git(" + quoted(dep.Git) + ", tag = " + quoted(dep.Tag) + ")"
		}
		return "git(" + quoted(dep.Git) + ", commit = " + quoted(dep.Commit) + ")"
	}
	return quoted(dep.Version)
}

// quoted is text as a build file has it.
func quoted(text string) string {
	var out strings.Builder
	out.WriteByte('"')
	for _, r := range text {
		switch {
		case r == '"' || r == '\\':
			out.WriteByte('\\')
			out.WriteRune(r)
		case r == '\n':
			out.WriteString(`\n`)
		case r < ' ' || r == 0x7f:
			fmt.Fprintf(&out, `\u{%x}`, r)
		default:
			out.WriteRune(r)
		}
	}
	out.WriteByte('"')
	return strings.ReplaceAll(out.String(), "${", `\${`)
}

// PackageYAML is the lynx.yaml of a published package whose project has a project.lynxb. It
// has what a registry and other projects need (docs/Registry.md).
func PackageYAML(cfg *Config) ([]byte, error) {
	section := func(pairs ...string) *yaml.Node {
		node := &yaml.Node{Kind: yaml.MappingNode, Tag: "!!map"}
		for i := 0; i < len(pairs); i += 2 {
			if pairs[i+1] != "" {
				node.Content = append(node.Content, scalar(pairs[i]), scalar(pairs[i+1]))
			}
		}
		return node
	}
	list := func() *yaml.Node { return &yaml.Node{Kind: yaml.SequenceNode, Tag: "!!seq"} }
	project := section("Name", cfg.Project.Name, "Version", cfg.Project.Version, "Description", cfg.Project.Description,
		"License", cfg.Project.License, "Repository", cfg.Project.Repository)
	if len(cfg.Project.Keywords) > 0 {
		words := list()
		for _, word := range cfg.Project.Keywords {
			words.Content = append(words.Content, scalar(word))
		}
		project.Content = append(project.Content, scalar("Keywords"), words)
	}
	directories := list()
	for _, directory := range cfg.Source.Directories {
		directories.Content = append(directories.Content, scalar(directory))
	}
	source := section("Entry", cfg.Source.Entry)
	source.Content = append(source.Content, scalar("Directories"), directories)
	root := &yaml.Node{Kind: yaml.MappingNode, Tag: "!!map", HeadComment: "# Written by `den publish` from project.lynxb."}
	root.Content = []*yaml.Node{
		scalar("Project"), project,
		scalar("Compiler"), section("Output", cfg.Compiler.Output),
		scalar("Source"), source,
		scalar("Output"), section("Type", cfg.Output.Type),
	}
	if len(cfg.Dependencies) > 0 {
		dependencies := list()
		for _, dep := range cfg.Dependencies {
			dependencies.Content = append(dependencies.Content, section("Name", dep.Name, "Version", dep.Version))
		}
		root.Content = append(root.Content, scalar("Dependencies"), dependencies)
	}
	var out bytes.Buffer
	encoder := yaml.NewEncoder(&out)
	encoder.SetIndent(2)
	if err := encoder.Encode(root); err != nil {
		return nil, err
	}
	return out.Bytes(), encoder.Close()
}
