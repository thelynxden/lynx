package project

import (
	"fmt"
	"os"
	"path/filepath"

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
	settings := "project {\n    name = \"" + name + "\"\n    version = \"0.1.0\"\n}\n"
	source := "void main()\n{\n    println(\"Hello from " + name + "!\");\n}\n"
	if library {
		settings += "\noutput.type = library\n"
		source = "// The module other projects import as \"" + name + "\".\n\nexport string greet(string who)\n{\n    return \"Hello, \" + who + \"!\";\n}\n"
	}
	files := map[string]string{
		config.LynxbName:                  settings,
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
