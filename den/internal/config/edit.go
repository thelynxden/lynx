package config

import (
	"bytes"
	"fmt"
	"regexp"
	"strings"

	"go.yaml.in/yaml/v4"
)

// Format says how to read and edit one of the project files.
type Format struct {
	// Name is the file's name.
	Name string
	// Add adds a dependency, or replaces the one with its name.
	Add func(data []byte, dep Dependency) ([]byte, error)
	// Remove removes a dependency; it is an error when there is none.
	Remove func(data []byte, name string) ([]byte, error)
	// SetVersion changes the version of a registry dependency.
	SetVersion func(data []byte, name, version string) ([]byte, error)
	// Parse checks the content of the file at `path`.
	Parse func(path string, data []byte) (*Config, error)
}

// YAML is lynx.yaml.
var YAML = Format{FileName, addYAML, removeYAML, setVersionYAML, Parse}

// Edits change a lynx.yaml through its YAML nodes, so comments, key order, and other
// formatting choices survive (docs/TASKS.md T17.13).

// addYAML adds `dep` to `Dependencies`, or replaces the entry with its name.
func addYAML(data []byte, dep Dependency) ([]byte, error) {
	return edit(data, func(root *yaml.Node) error {
		list := child(root, "Dependencies")
		if list == nil || isNull(list) {
			if list == nil {
				list = &yaml.Node{}
				root.Content = append(root.Content, scalar("Dependencies"), list)
			}
			*list = yaml.Node{Kind: yaml.SequenceNode, Tag: "!!seq"}
		}
		entry := &yaml.Node{Kind: yaml.MappingNode, Tag: "!!map"}
		add := func(key, value string) {
			if value != "" {
				entry.Content = append(entry.Content, scalar(key), scalar(value))
			}
		}
		add("Name", dep.Name)
		add("Version", dep.Version)
		add("Path", dep.Path)
		add("Git", dep.Git)
		add("Tag", dep.Tag)
		add("Commit", dep.Commit)
		for i, item := range list.Content {
			if name := child(item, "Name"); name != nil && name.Value == dep.Name {
				// Keep the comments that belong to the replaced entry.
				entry.HeadComment, entry.LineComment, entry.FootComment = item.HeadComment, item.LineComment, item.FootComment
				list.Content[i] = entry
				return nil
			}
		}
		list.Content = append(list.Content, entry)
		return nil
	})
}

// removeYAML removes the entry for `name`; it is an error when there is none.
func removeYAML(data []byte, name string) ([]byte, error) {
	return edit(data, func(root *yaml.Node) error {
		list := child(root, "Dependencies")
		if list != nil && list.Kind == yaml.SequenceNode {
			for i, item := range list.Content {
				if n := child(item, "Name"); n != nil && n.Value == name {
					list.Content = append(list.Content[:i], list.Content[i+1:]...)
					return nil
				}
			}
		}
		return fmt.Errorf("lynx.yaml has no dependency `%s`", name)
	})
}

// setVersionYAML changes the `Version` of a registry dependency.
func setVersionYAML(data []byte, name, version string) ([]byte, error) {
	return edit(data, func(root *yaml.Node) error {
		list := child(root, "Dependencies")
		if list != nil && list.Kind == yaml.SequenceNode {
			for _, item := range list.Content {
				if n := child(item, "Name"); n != nil && n.Value == name {
					v := child(item, "Version")
					if v == nil {
						return fmt.Errorf("dependency `%s` does not come from the registry", name)
					}
					v.Value = version
					return nil
				}
			}
		}
		return fmt.Errorf("lynx.yaml has no dependency `%s`", name)
	})
}

func edit(data []byte, change func(root *yaml.Node) error) ([]byte, error) {
	var doc yaml.Node
	if err := yaml.Unmarshal(data, &doc); err != nil {
		return nil, err
	}
	if len(doc.Content) == 0 || doc.Content[0].Kind != yaml.MappingNode {
		return nil, fmt.Errorf("lynx.yaml is not a mapping of keys to values")
	}
	if err := change(doc.Content[0]); err != nil {
		return nil, err
	}
	var out bytes.Buffer
	encoder := yaml.NewEncoder(&out)
	encoder.SetIndent(2)
	if err := encoder.Encode(&doc); err != nil {
		return nil, err
	}
	if err := encoder.Close(); err != nil {
		return nil, err
	}
	return restoreBlankLines(data, out.Bytes()), nil
}

var topLevelKey = regexp.MustCompile(`^([A-Za-z][A-Za-z0-9]*):`)

// sectionStarts gives, for each top-level key, the line its block starts on: the key, or
// the comment lines right above it.
func sectionStarts(lines []string) map[string]int {
	starts := map[string]int{}
	for i, line := range lines {
		m := topLevelKey.FindStringSubmatch(line)
		if m == nil {
			continue
		}
		start := i
		for start > 0 && strings.HasPrefix(lines[start-1], "#") {
			start--
		}
		starts[m[1]] = start
	}
	return starts
}

// restoreBlankLines puts back the blank lines that separated top-level sections in the
// original file, which the YAML encoder drops. A new section is separated too when the
// file separated its sections.
func restoreBlankLines(original, edited []byte) []byte {
	before := strings.Split(strings.ReplaceAll(string(original), "\r\n", "\n"), "\n")
	separated := map[string]bool{}
	anySeparated := false
	for key, start := range sectionStarts(before) {
		if start > 0 && strings.TrimSpace(before[start-1]) == "" {
			separated[key] = true
			anySeparated = true
		}
	}
	after := strings.Split(string(edited), "\n")
	known := sectionStarts(before)
	blankBefore := map[int]bool{}
	for key, start := range sectionStarts(after) {
		_, existed := known[key]
		if start > 0 && (separated[key] || (!existed && anySeparated)) {
			blankBefore[start] = true
		}
	}
	var out []string
	for i, line := range after {
		if blankBefore[i] && len(out) > 0 && out[len(out)-1] != "" {
			out = append(out, "")
		}
		out = append(out, line)
	}
	return []byte(strings.Join(out, "\n"))
}

// child is the value of `key` in a mapping node, or nil.
func child(mapping *yaml.Node, key string) *yaml.Node {
	if mapping == nil || mapping.Kind != yaml.MappingNode {
		return nil
	}
	for i := 0; i+1 < len(mapping.Content); i += 2 {
		if mapping.Content[i].Value == key {
			return mapping.Content[i+1]
		}
	}
	return nil
}

func scalar(value string) *yaml.Node {
	return &yaml.Node{Kind: yaml.ScalarNode, Tag: "!!str", Value: value}
}
