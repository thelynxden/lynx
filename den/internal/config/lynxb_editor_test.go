package config

import (
	"os"
	"slices"
	"strings"
	"testing"
)

func TestFormatLynxb(t *testing.T) {
	const messy = `

import   { a } from "./a.lynx";
project{


name="app"
  version   =    "1.0.0"   // first
keywords = [ "one" ,"two" ]

}
dependencies { a = "1.0.0" }
dependencies{
b=git( "https://example.com" ,
tag="v1" )
}
build.clean = true // short
build.warnings = false // länger
/* A comment
     as it is */
when os=="linux"&&arch!="aarch64"{ build.clean=true }


output.name = """
  two
    lines ${ env( "X" )  ??  "y" }
  """
source.directories+=[
"gen/"

// a comment
"more/",
]
task x{
before=build
      run {
        if (a)
        {
          b( "  } " );

        }


      }
}
task y{ after=[ x ]
run{ a();
b(); } }
task z { run {} }`
	const clean = `import   { a } from "./a.lynx";
project {
    name = "app"
    version = "1.0.0" // first
    keywords = ["one", "two"]
}
dependencies { a = "1.0.0" }
dependencies {
    b = git("https://example.com",
        tag = "v1")
}
build.clean = true     // short
build.warnings = false // länger
/* A comment
     as it is */
when os == "linux" && arch != "aarch64" { build.clean = true }

output.name = """
  two
    lines ${ env( "X" )  ??  "y" }
  """
source.directories += [
    "gen/"

    // a comment
    "more/",
]
task x {
    before = build
    run {
        if (a)
        {
          b( "  } " );

        }
    }
}
task y { after = [x]
    run {
        a();
        b();
    } }
task z { run { } }
`
	for _, source := range []string{messy, clean, strings.ReplaceAll(messy, "\n", "\r\n")} {
		got, err := FormatLynxb(LynxbName, []byte(source))
		if err != nil {
			t.Fatal(err)
		}
		want := clean
		if strings.Contains(source, "\r\n") {
			want = strings.ReplaceAll(clean, "\n", "\r\n")
		}
		if string(got) != want {
			t.Errorf("got\n%s\nwant\n%s", got, want)
		}
	}
	// The examples have this form already.
	for _, name := range []string{"minimal", "library", "application", "minecraft-server"} {
		data, err := os.ReadFile(examplePath("build-files", name, LynxbName))
		if err != nil {
			t.Fatal(err)
		}
		if got, err := FormatLynxb(LynxbName, data); err != nil || string(got) != string(data) {
			t.Errorf("%s: %v\n%s", name, err, got)
		}
	}
	if _, err := FormatLynxb(LynxbName, []byte("project {")); err == nil {
		t.Error("an invalid file was formatted")
	}
}

func TestSuggestLynxb(t *testing.T) {
	versions := func(name string) []string { return []string{name + "-version"} }
	// The place is at |.
	tests := []struct{ source, has, hasNot string }{
		{"|", "project dependencies compiler task profile when let", "name"},
		{"comp|", "compiler", "optimization"},
		{"compiler.|", "optimization output target", "compiler task"},
		{"compiler {\n    |\n}", "optimization output target", "task"},
		{"compiler { |", "optimization", ""},
		{"compiler.optimization = |", "debug release", "true"},
		{"compiler {\n optimization = r|", "debug release", ""},
		{"build { clean = |", "true false", ""},
		{"let x = \"1\"\noutput.name = |", "x env project.name", "true"},
		{"let x = \"1\"\nproject.license = |", "project.name", "x env"},
		{"profile release {\n    |", "compiler output", "task"},
		{"profile release {\n    compiler {\n        |", "optimization", "compiler"},
		{"when |", "os arch", "task"},
		{"when os == \"|", "windows macos linux", "x86_64"},
		{"when os != \"linux\" && arch == \"|", "x86_64 aarch64", "windows"},
		{"dependencies {\n    json = \"|", "json-version", ""},
		{"dependencies { json = \"|", "json-version", ""},
		{"profile a { compiler { optimization = |", "debug release", ""},
		{"dependencies.json = \"1.|", "json-version", ""},
		{"dependencies {\n    json = |", "path git", ""},
		{"task a {\n    |", "description before after inputs outputs run", "compiler"},
		{"task b { }\ntask a {\n    after = [|", "build b", ""},
		{"task a {\n    before = |", "build", ""},
		{"task a { run { \"}\" }\n |", "outputs", ""},
	}
	for _, test := range tests {
		offset := strings.Index(test.source, "|")
		var labels []string
		for _, s := range SuggestLynxb(strings.Replace(test.source, "|", "", 1), offset, versions) {
			labels = append(labels, s.Label)
		}
		for want := range strings.FieldsSeq(test.has) {
			if !slices.Contains(labels, want) {
				t.Errorf("%q: %q is not in %q", test.source, want, labels)
			}
		}
		for other := range strings.FieldsSeq(test.hasNot) {
			if slices.Contains(labels, other) {
				t.Errorf("%q: %q is in %q", test.source, other, labels)
			}
		}
	}
	for _, source := range []string{"// |", "/* |", "output.name = \"|", "dependencies.a = \"\"|", "task a { run { |", "task a { run { if (x) { |"} {
		if got := SuggestLynxb(strings.Replace(source, "|", "", 1), strings.Index(source, "|"), versions); len(got) > 0 {
			t.Errorf("%q: %v", source, got)
		}
	}
	for name := range settings {
		if about[name] == "" {
			t.Errorf("%s has no description", name)
		}
	}
}
