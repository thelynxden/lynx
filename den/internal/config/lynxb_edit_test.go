package config

import (
	"reflect"
	"strings"
	"testing"
)

func TestLynxbEdits(t *testing.T) {
	add := func(dep Dependency) func([]byte) ([]byte, error) {
		return func(data []byte) ([]byte, error) { return Lynxb.Add(data, dep) }
	}
	remove := func(name string) func([]byte) ([]byte, error) {
		return func(data []byte) ([]byte, error) { return Lynxb.Remove(data, name) }
	}
	version := Dependency{Name: "json", Version: "2.1.0"}
	const block = "// The database\ndependencies {\n  sqlite = \"1.0.0\" // stable\n\n  // Ours\n  text-tools = path(\n    \"../text\")\n}\n"
	tests := []struct {
		name, before string
		edit         func([]byte) ([]byte, error)
		after        string
	}{
		{"add to a block", block, add(version), strings.Replace(block, "\"../text\")\n", "\"../text\")\n  json = \"2.1.0\"\n", 1)},
		{"add after a comment", "dependencies {\n    a = \"1.0.0\"\n    // the end\n}\n", add(version), "dependencies {\n    a = \"1.0.0\"\n    // the end\n    json = \"2.1.0\"\n}\n"},
		{"add to an empty block", "dependencies {\n}\n", add(version), "dependencies {\n    json = \"2.1.0\"\n}\n"},
		{"add to a block on one line", "dependencies { a = \"1.0.0\" }\n", add(version), "dependencies { a = \"1.0.0\"\n    json = \"2.1.0\"\n}\n"},
		{"add after dots", "dependencies.a = \"1.0.0\" // one\nbuild.clean = true\n", add(version), "dependencies.a = \"1.0.0\" // one\ndependencies.json = \"2.1.0\"\nbuild.clean = true\n"},
		{"add a path", "dependencies {\n}\n", add(Dependency{Name: "x", Path: `..\a "b" ${c}`}), "dependencies {\n    x = path(\"..\\\\a \\\"b\\\" \\${c}\")\n}\n"},
		{"add a commit", "dependencies {\n}\n", add(Dependency{Name: "x", Git: "https://e.com", Commit: "abc"}), "dependencies {\n    x = git(\"https://e.com\", commit = \"abc\")\n}\n"},
		{"replace", block, add(Dependency{Name: "sqlite", Git: "https://e.com", Tag: "v1"}), strings.Replace(block, "\"1.0.0\"", "git(\"https://e.com\", tag = \"v1\")", 1)},
		{"replace over several lines", block, add(Dependency{Name: "text-tools", Version: "1.0.0"}), strings.Replace(block, "path(\n    \"../text\")", "\"1.0.0\"", 1)},
		{"remove a line and its comment", block, remove("sqlite"), strings.Replace(block, "  sqlite = \"1.0.0\" // stable\n", "", 1)},
		{"remove over several lines", block, remove("text-tools"), strings.Replace(block, "  text-tools = path(\n    \"../text\")\n", "", 1)},
		{"remove on the block's line", "dependencies { a = \"1.0.0\" }\n", remove("a"), "dependencies {  }\n"},
		{"update", block, func(data []byte) ([]byte, error) { return Lynxb.SetVersion(data, "sqlite", "1.5.0") }, strings.Replace(block, "1.0.0", "1.5.0", 1)},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			for _, newline := range []string{"\n", "\r\n"} {
				before := strings.ReplaceAll(lynxbProject+test.before, "\n", newline)
				got, err := test.edit([]byte(before))
				if err != nil {
					t.Fatal(err)
				}
				if want := strings.ReplaceAll(lynxbProject+test.after, "\n", newline); string(got) != want {
					t.Errorf("got\n%s\nwant\n%s", got, want)
				}
				if _, err := ParseBuildFile(LynxbName, got, testOptions); err != nil {
					t.Errorf("the edited file is invalid: %v", err)
				}
			}
		})
	}

	for before, after := range map[string]string{
		lynxbProject + "\nbuild.clean = true\n":             lynxbProject + "\ndependencies {\n    json = \"2.1.0\"\n}\n\nbuild.clean = true\n",
		lynxbProject:                                        lynxbProject + "\ndependencies {\n    json = \"2.1.0\"\n}\n",
		"project.name = \"a\"\nproject.version = \"1.0.0\"": "project.name = \"a\"\nproject.version = \"1.0.0\"\n\ndependencies {\n    json = \"2.1.0\"\n}\n",
	} {
		if got, err := Lynxb.Add([]byte(before), version); err != nil || string(got) != after {
			t.Errorf("got %v\n%s\nwant\n%s", err, got, after)
		}
	}

	for name, edit := range map[string]func([]byte) ([]byte, error){
		"has no dependency `none`": remove("none"),
		"must be lowercase":        add(Dependency{Name: "a b", Version: "1.0.0"}),
		"does not come from the registry": func(data []byte) ([]byte, error) {
			return Lynxb.SetVersion(data, "text-tools", "1.0.0")
		},
	} {
		if _, err := edit([]byte(lynxbProject + block)); err == nil || !strings.Contains(err.Error(), name) {
			t.Errorf("got %v, want %q", err, name)
		}
	}
}

// What a registry reads of a published package is what the build file says.
func TestPackageYAML(t *testing.T) {
	fixed, err := ParseFixed(LynxbName, []byte(lynxbProject+`
project {
    description = "Says: \"yes\" # no"
    license = "MIT"
    repository = "https://example.com"
    keywords = ["one", "two"]
}
source.entry = "src/lib.lynx"
output.type = library
dependencies.other = "1.0.0"
`))
	if err != nil {
		t.Fatal(err)
	}
	data, err := PackageYAML(fixed)
	if err != nil {
		t.Fatal(err)
	}
	got, err := Parse(FileName, data)
	if err != nil {
		t.Fatalf("%v in\n%s", err, data)
	}
	if !reflect.DeepEqual(withoutLines(got), withoutLines(fixed)) {
		t.Errorf("got  %+v\nwant %+v\n%s", got, fixed, data)
	}
}
