package cli

import (
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"github.com/rogpeppe/go-internal/testscript"
)

func TestMain(m *testing.M) {
	testscript.Main(m, map[string]func(){
		"den": func() { os.Exit(Execute("0.1.0")) },
	})
}

// lynxc finds the compiler the scripts build with: LYNXC, else the workspace's debug
// build. CI builds it first (DEN_REQUIRE_LYNXC=1); elsewhere scripts that need it skip.
func lynxc(t *testing.T) string {
	path := os.Getenv("LYNXC")
	if path == "" {
		name := "lynxc"
		if runtime.GOOS == "windows" {
			name += ".exe"
		}
		path, _ = filepath.Abs(filepath.Join("..", "..", "..", "target", "debug", name))
	}
	if _, err := os.Stat(path); err != nil {
		if os.Getenv("DEN_REQUIRE_LYNXC") == "1" {
			t.Fatalf("lynxc is required but missing at %s; build it with `cargo build -p lynxc`", path)
		}
		return ""
	}
	return path
}

func TestScripts(t *testing.T) {
	compiler := lynxc(t)
	examples, _ := filepath.Abs(filepath.Join("..", "..", "..", "docs", "examples"))
	testscript.Run(t, testscript.Params{
		Dir: filepath.Join("testdata", "script"),
		Setup: func(env *testscript.Env) error {
			// C compilers find their tools through the host environment (on Windows,
			// Visual Studio's variables), so pass it on, without Lynx's own settings.
			set := map[string]bool{}
			for _, v := range env.Vars {
				name, _, _ := strings.Cut(v, "=")
				set[strings.ToUpper(name)] = true
			}
			for _, v := range os.Environ() {
				name, _, _ := strings.Cut(v, "=")
				upper := strings.ToUpper(name)
				if name == "" || set[upper] || strings.HasPrefix(upper, "LYNX_") {
					continue
				}
				env.Vars = append(env.Vars, v)
			}
			// lynxc caches its compiled runtime under the home directory, which testscript
			// replaces with /no-home; Den's own storage stays in LYNX_HOME below.
			for _, name := range []string{"HOME", "USERPROFILE"} {
				if value := os.Getenv(name); value != "" {
					env.Setenv(name, value)
				}
			}
			if compiler != "" {
				// After the first directory, which holds the `den` under test: an older one may
				// lie next to the compiler.
				separator := string(os.PathListSeparator)
				own, rest, _ := strings.Cut(env.Getenv("PATH"), separator)
				env.Setenv("PATH", strings.Join([]string{own, filepath.Dir(compiler), rest}, separator))
			}
			env.Setenv("LYNX_HOME", filepath.Join(env.WorkDir, ".lynx-home"))
			env.Setenv("EXAMPLES", examples)
			exe := ""
			if runtime.GOOS == "windows" {
				exe = ".exe"
			}
			env.Setenv("exe", exe)
			return nil
		},
		Condition: func(cond string) (bool, error) {
			if cond == "lynxc" {
				return compiler != "", nil
			}
			return false, nil
		},
	})
}
