package project

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/thelynxden/lynx/den/internal/config"
)

// Create makes a new project in `dir` from a template: an application with `main`, or a
// library to be used as a dependency.
func Create(dir, name string, library bool) error {
	if !config.PackageName.MatchString(name) {
		return fmt.Errorf("%q cannot be a project name: use lowercase letters, digits, `-`, and `_`, starting with a letter", name)
	}
	if entries, err := os.ReadDir(dir); err == nil && len(entries) > 0 {
		return fmt.Errorf("%s already exists and is not empty", dir)
	}
	kind := "Executable"
	source := "void main()\n{\n    println(\"Hello from " + name + "!\");\n}\n"
	if library {
		kind = "Library"
		source = "// The module other projects import as \"" + name + "\".\n\nexport string greet(string who)\n{\n    return \"Hello, \" + who + \"!\";\n}\n"
	}
	files := map[string]string{
		config.FileName: strings.Join([]string{
			"Project:",
			"  Name: " + name,
			"  Version: 0.1.0",
			"",
			"Compiler:",
			"  Optimization: Debug",
			"  Output: build/",
			"",
			"Source:",
			"  Entry: src/main.lynx",
			"",
			"Output:",
			"  Type: " + kind,
			"",
		}, "\n"),
		filepath.Join("src", "main.lynx"): source,
		".gitignore":                      "build/\n.lynx/\n",
	}
	for relative, content := range files {
		path := filepath.Join(dir, relative)
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			return err
		}
		if err := os.WriteFile(path, []byte(content), 0o644); err != nil {
			return err
		}
	}
	return nil
}
