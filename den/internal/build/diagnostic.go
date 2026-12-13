package build

import (
	"fmt"
	"path/filepath"
	"strings"
)

// Diagnostic is one line of `lynxc --message-format json` (schemas in the compiler
// repository; version 1).
type Diagnostic struct {
	Severity string   `json:"severity"`
	Code     string   `json:"code"`
	Message  string   `json:"message"`
	Labels   []Label  `json:"labels"`
	Notes    []string `json:"notes"`
	Help     []string `json:"help"`
}

type Label struct {
	File    string `json:"file"`
	Line    int    `json:"line"`
	Column  int    `json:"column"`
	Message string `json:"message"`
	Primary bool   `json:"primary"`
}

// Render shows a diagnostic as text, with files relative to the project:
//
//	error[E0103]: expected `integer`, found `string`
//	  --> src/main.lynx:3:17: this does not match the variable's type
//	  = note: ...
func (d Diagnostic) Render(projectDir string) string {
	var out strings.Builder
	out.WriteString(d.Severity)
	if d.Code != "" {
		fmt.Fprintf(&out, "[%s]", d.Code)
	}
	fmt.Fprintf(&out, ": %s\n", d.Message)
	for _, primary := range []bool{true, false} {
		for _, label := range d.Labels {
			if label.Primary != primary {
				continue
			}
			arrow := "-->"
			if !primary {
				arrow = "..."
			}
			fmt.Fprintf(&out, "  %s %s:%d:%d", arrow, relativeTo(projectDir, label.File), label.Line, label.Column)
			if label.Message != "" {
				fmt.Fprintf(&out, ": %s", label.Message)
			}
			out.WriteString("\n")
		}
	}
	for _, note := range d.Notes {
		fmt.Fprintf(&out, "  = note: %s\n", note)
	}
	for _, help := range d.Help {
		fmt.Fprintf(&out, "  = help: %s\n", help)
	}
	return out.String()
}

func relativeTo(dir, file string) string {
	if relative, err := filepath.Rel(dir, file); err == nil && !strings.HasPrefix(relative, "..") {
		return filepath.ToSlash(relative)
	}
	return filepath.ToSlash(file)
}
