package deps

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/thelynxden/lynx/den/internal/config"
	"github.com/thelynxden/lynx/den/internal/registry"
	"github.com/thelynxden/lynx/den/internal/storage"
)

// write creates files under `dir`.
func write(t *testing.T, dir string, files map[string]string) {
	t.Helper()
	for name, content := range files {
		path := filepath.Join(dir, filepath.FromSlash(name))
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
}

// library is a lynx.yaml of a library package.
func library(name, version string, deps ...string) string {
	text := "Project:\n  Name: " + name + "\n  Version: " + version + "\nOutput:\n  Type: Library\n"
	if len(deps) > 0 {
		text += "Dependencies:\n"
		for _, d := range deps {
			text += d
		}
	}
	return text
}

func needs(name, version string) string {
	return "  - Name: " + name + "\n    Version: " + version + "\n"
}

// publish puts a library version into a directory registry.
func publish(t *testing.T, registryDir, name, version string, deps ...registry.Requirement) {
	t.Helper()
	dir := t.TempDir()
	var lines []string
	for _, d := range deps {
		lines = append(lines, needs(d.Name, d.Version))
	}
	write(t, dir, map[string]string{
		"lynx.yaml":     library(name, version, lines...),
		"src/main.lynx": "export string version()\n{\n    return \"" + name + " " + version + "\";\n}\n",
	})
	archive, err := registry.Pack(dir, "build/", nil)
	if err != nil {
		t.Fatal(err)
	}
	client := &registry.Client{Base: "file://" + filepath.ToSlash(registryDir)}
	if err := client.Publish(name, version, archive, deps); err != nil {
		t.Fatal(err)
	}
}

type fixture struct {
	project  string
	registry string
	resolver *Resolver
}

func newFixture(t *testing.T) *fixture {
	f := &fixture{project: t.TempDir(), registry: t.TempDir()}
	f.resolver = &Resolver{
		ProjectDir: f.project,
		Storage:    &storage.Storage{Root: t.TempDir()},
		Registry: func() (*registry.Client, error) {
			return &registry.Client{Base: "file://" + filepath.ToSlash(f.registry)}, nil
		},
	}
	return f
}

func (f *fixture) resolve(t *testing.T, yaml string, lock *Lock) ([]*Package, *Lock, error) {
	t.Helper()
	cfg, err := config.Parse("lynx.yaml", []byte(yaml))
	if err != nil {
		t.Fatal(err)
	}
	return f.resolver.Resolve(cfg, lock)
}

func summary(packages []*Package) string {
	var parts []string
	for _, p := range packages {
		parts = append(parts, p.Name+"@"+p.Version)
	}
	return strings.Join(parts, " ")
}

const app = "Project:\n  Name: app\n  Version: 1.0.0\nDependencies:\n"

func TestMinimalVersionSelection(t *testing.T) {
	tests := []struct {
		name, deps, want, err string
	}{
		// a and b both need c; the higher minimum wins, not the latest release.
		{"diamond", needs("a", "1.0.0") + needs("b", "1.0.0"), "a@1.0.0 b@1.0.0 c@1.3.0", ""},
		// The project's own minimum for c is higher than what a and b ask for.
		{"direct requirement wins", needs("a", "1.0.0") + needs("c", "1.4.0"), "a@1.0.0 c@1.4.0", ""},
		{"lower versions are never chosen", needs("c", "1.1.0"), "c@1.1.0", ""},
		{"missing version", needs("c", "9.0.0"), "", "no version 9.0.0 of `c` (required by `app`)"},
		{"missing package", needs("nothing", "1.0.0"), "", "no package `nothing`"},
		{"missing transitive version", needs("broken", "1.0.0"), "", "no version 5.0.0 of `c` (required by `broken`)"},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			f := newFixture(t)
			for _, v := range []string{"1.1.0", "1.3.0", "1.4.0", "2.0.0"} {
				publish(t, f.registry, "c", v)
			}
			publish(t, f.registry, "a", "1.0.0", registry.Requirement{Name: "c", Version: "1.1.0"})
			publish(t, f.registry, "b", "1.0.0", registry.Requirement{Name: "c", Version: "1.3.0"})
			publish(t, f.registry, "broken", "1.0.0", registry.Requirement{Name: "c", Version: "5.0.0"})
			packages, _, err := f.resolve(t, app+test.deps, nil)
			if test.err != "" {
				if err == nil || !strings.Contains(err.Error(), test.err) {
					t.Fatalf("got %v, want an error containing %q", err, test.err)
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			if got := summary(packages); got != test.want {
				t.Errorf("got %s, want %s", got, test.want)
			}
		})
	}
}

func TestLocalPackages(t *testing.T) {
	f := newFixture(t)
	publish(t, f.registry, "c", "1.0.0")
	// Two local libraries next to the project: `first` uses `second` and c from the
	// registry; the project's own `c` from a directory replaces the registry's.
	root := filepath.Dir(f.project)
	write(t, filepath.Join(root, "first"), map[string]string{"lynx.yaml": library("first", "0.3.0", "  - Name: second\n    Path: ../second\n", needs("c", "1.0.0"))})
	write(t, filepath.Join(root, "second"), map[string]string{"lynx.yaml": library("second", "0.4.0")})
	write(t, filepath.Join(root, "localc"), map[string]string{"lynx.yaml": library("c", "7.0.0")})
	packages, lock, err := f.resolve(t, app+"  - Name: first\n    Path: ../first\n  - Name: c\n    Path: ../localc\n", nil)
	if err != nil {
		t.Fatal(err)
	}
	if got := summary(packages); got != "c@7.0.0 first@0.3.0 second@0.4.0" {
		t.Errorf("got %s", got)
	}
	if lock.Packages[2].Source != "path:../second" || lock.Packages[2].Hash != "" {
		t.Errorf("lock entry: %+v", lock.Packages[2])
	}
	if _, _, err := f.resolve(t, app+"  - Name: first\n    Path: ../second\n", nil); err == nil || !strings.Contains(err.Error(), "is the package `second`") {
		t.Errorf("a directory with another package: %v", err)
	}
	write(t, filepath.Join(root, "notlib"), map[string]string{"lynx.yaml": "Project:\n  Name: notlib\n  Version: 1.0.0\n"})
	if _, _, err := f.resolve(t, app+"  - Name: notlib\n    Path: ../notlib\n", nil); err == nil || !strings.Contains(err.Error(), "is not a library") {
		t.Errorf("an application as a dependency: %v", err)
	}
}

func TestGitDependency(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	f := newFixture(t)
	repo := t.TempDir()
	run := func(args ...string) string {
		t.Helper()
		cmd := exec.Command("git", args...)
		cmd.Dir = repo
		cmd.Env = append(os.Environ(), "GIT_AUTHOR_NAME=t", "GIT_AUTHOR_EMAIL=t@example.com", "GIT_COMMITTER_NAME=t", "GIT_COMMITTER_EMAIL=t@example.com")
		out, err := cmd.CombinedOutput()
		if err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, out)
		}
		return strings.TrimSpace(string(out))
	}
	run("init", "--quiet")
	write(t, repo, map[string]string{"lynx.yaml": library("remote", "0.0.1"), "src/main.lynx": "export integer one()\n{\n    return 1;\n}\n"})
	run("add", ".")
	run("commit", "--quiet", "-m", "first")
	run("tag", "v1.2.0")
	first := run("rev-parse", "HEAD")
	write(t, repo, map[string]string{"src/main.lynx": "export integer one()\n{\n    return 2;\n}\n"})
	run("commit", "--quiet", "-am", "second")
	url := "file://" + filepath.ToSlash(repo)

	packages, lock, err := f.resolve(t, app+"  - Name: remote\n    Git: "+url+"\n    Tag: v1.2.0\n", nil)
	if err != nil {
		t.Fatal(err)
	}
	p := packages[0]
	if p.Version != "1.2.0" || p.Commit != first || !strings.HasPrefix(p.Hash, "sha256:") {
		t.Errorf("package: %+v", p)
	}
	source, _ := os.ReadFile(filepath.Join(p.Dir, "src", "main.lynx"))
	if !strings.Contains(string(source), "return 1") {
		t.Errorf("checked out the wrong commit: %s", source)
	}
	if lock.Packages[0].Commit != first || lock.Packages[0].Rev != "v1.2.0" {
		t.Errorf("lock: %+v", lock.Packages[0])
	}
	packages, _, err = f.resolve(t, app+"  - Name: remote\n    Git: "+url+"\n    Commit: "+first+"\n", nil)
	if err != nil || packages[0].Commit != first {
		t.Errorf("by commit: %v", err)
	}
	if _, _, err := f.resolve(t, app+"  - Name: remote\n    Git: "+url+"\n    Tag: v9.9.9\n", nil); err == nil || !strings.Contains(err.Error(), "no tag or commit") {
		t.Errorf("a missing tag: %v", err)
	}
}

func TestLockFile(t *testing.T) {
	f := newFixture(t)
	publish(t, f.registry, "c", "1.0.0")
	publish(t, f.registry, "c", "1.1.0")
	yaml := app + needs("c", "1.0.0")
	_, lock, err := f.resolve(t, yaml, nil)
	if err != nil {
		t.Fatal(err)
	}
	encoded := lock.Encode()
	if !strings.Contains(string(encoded), `"version": "1.0.0"`) || !strings.Contains(string(encoded), `"hash": "sha256:`) {
		t.Errorf("lock: %s", encoded)
	}
	// The same inputs give the same bytes.
	_, again, _ := f.resolve(t, yaml, nil)
	if string(again.Encode()) != string(encoded) {
		t.Error("resolving twice gave different lock files")
	}
	// A lock that fits is used as it is, even when the registry has newer versions.
	cfg, _ := config.Parse("lynx.yaml", []byte(yaml))
	if !lock.Fits(cfg, f.project) {
		t.Error("the lock should fit")
	}
	higher, _ := config.Parse("lynx.yaml", []byte(app+needs("c", "1.1.0")))
	if lock.Fits(higher, f.project) {
		t.Error("a higher requirement does not fit the lock")
	}
	packages, _, err := f.resolve(t, app+needs("c", "1.1.0"), lock)
	if err != nil || packages[0].Version != "1.1.0" {
		t.Errorf("re-resolving: %v %s", err, summary(packages))
	}
	// A package whose files changed fails verification.
	write(t, filepath.Join(f.resolver.Storage.Root, "packages", "registry", "c@1.0.0"), map[string]string{"src/main.lynx": "tampered"})
	if _, _, err := f.resolve(t, yaml, lock); err == nil || !strings.Contains(err.Error(), "integrity check failed for `c`") {
		t.Errorf("tampering: %v", err)
	}
	// Lock files round-trip.
	if err := lock.Write(f.project); err != nil {
		t.Fatal(err)
	}
	read, err := ReadLock(f.project)
	if err != nil || string(read.Encode()) != string(encoded) {
		t.Errorf("reading the lock back: %v", err)
	}
}
