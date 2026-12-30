// Package build turns a project into an executable with lynxc (Architecture §2.2): it
// resolves dependencies, writes a build plan, runs the compiler, shows its diagnostics,
// and skips builds whose inputs have not changed (Architecture §9).
package build

import (
	"bufio"
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"

	"github.com/thelynxden/lynx/den/internal/deps"
	"github.com/thelynxden/lynx/den/internal/project"
	"github.com/thelynxden/lynx/den/internal/storage"
	"github.com/thelynxden/lynx/den/internal/style"
	"github.com/thelynxden/lynx/den/internal/toolchain"
)

// Builder builds one project.
type Builder struct {
	Project  *project.Project
	Storage  *storage.Storage
	Compiler *toolchain.Compiler
	Resolver *deps.Resolver
	// Release overrides the project's `Compiler.Optimization` with Release.
	Release bool
	// prepared is set once the build file's tasks ran and the dependencies resolved.
	prepared bool
	packages []*deps.Package
	// tasks is the program of project.lynxb's tasks, once it is compiled, and ran the tasks
	// that ran or were up to date.
	tasks *taskProgram
	ran   map[string]bool
	// Stdout gets progress; Stderr gets diagnostics.
	Stdout, Stderr io.Writer
}

// ErrCompile means the program has errors, which were shown.
var ErrCompile = errors.New("the build failed")

// InternalError means lynxc itself failed (its exit code 2).
type InternalError struct{ Message string }

func (e *InternalError) Error() string { return e.Message }

// Mode is "debug" or "release".
func (b *Builder) Mode() string {
	if b.Release || b.Project.Config.Compiler.Optimization == "Release" {
		return "release"
	}
	return "debug"
}

// Dependencies resolves and fetches the dependencies, and updates lynx.lock.
func (b *Builder) Dependencies() ([]*deps.Package, error) {
	lock, err := deps.ReadLock(b.Project.Dir)
	if err != nil {
		return nil, err
	}
	packages, lock, err := b.Resolver.Resolve(b.Project.Config, lock)
	if err != nil {
		return nil, err
	}
	if err := lock.Write(b.Project.Dir); err != nil {
		return nil, err
	}
	return packages, nil
}

// prepare runs the build file's tasks, once, and resolves the dependencies.
func (b *Builder) prepare() ([]*deps.Package, error) {
	if b.prepared {
		return b.packages, nil
	}
	if err := b.runTasks(); err != nil {
		return nil, err
	}
	packages, err := b.Dependencies()
	if err != nil {
		return nil, err
	}
	b.prepared, b.packages = true, packages
	return packages, nil
}

// planPackage is a package in the build plan (schemas/build-plan.schema.json).
type planPackage struct {
	Root  string `json:"root"`
	Entry string `json:"entry"`
}

type plan struct {
	Version  int                    `json:"version"`
	Entry    string                 `json:"entry"`
	Output   string                 `json:"output"`
	Mode     string                 `json:"mode"`
	Packages map[string]planPackage `json:"packages,omitempty"`
}

// planPackages is the build plan's `packages`: where each package's modules are.
func planPackages(packages []*deps.Package) map[string]planPackage {
	out := map[string]planPackage{}
	for _, pkg := range packages {
		entry := filepath.Join(pkg.Dir, filepath.FromSlash(pkg.Config.Source.Entry))
		out[pkg.Name] = planPackage{Root: filepath.Dir(entry), Entry: filepath.Base(entry)}
	}
	return out
}

// Metadata is what editors need to check a project's files (`den metadata`): its entry
// module and the packages it can import, as in the build plan.
type Metadata struct {
	Version  int                    `json:"version"`
	Entry    string                 `json:"entry"`
	Packages map[string]planPackage `json:"packages"`
}

// Metadata resolves the dependencies, fetching them if needed, without building anything
// or running build tasks.
func (b *Builder) Metadata() (Metadata, error) {
	packages, err := b.Dependencies()
	if err != nil {
		return Metadata{}, err
	}
	return Metadata{Version: 1, Entry: b.Project.Entry(), Packages: planPackages(packages)}, nil
}

// writePlan writes the build plan into the storage's metadata, with absolute paths.
func (b *Builder) writePlan(packages []*deps.Package, output string) (string, error) {
	dir, err := b.Storage.Dir("metadata", storage.ProjectKey(b.Project.Dir))
	if err != nil {
		return "", err
	}
	p := plan{Version: 1, Entry: b.Project.Entry(), Output: output, Mode: b.Mode(), Packages: planPackages(packages)}
	data, err := json.MarshalIndent(p, "", "  ")
	if err != nil {
		return "", err
	}
	path := filepath.Join(dir, "build-plan.json")
	return path, os.WriteFile(path, append(data, '\n'), 0o644)
}

// Build compiles the program, unless nothing changed since the last build. It returns
// the executable and whether it was already up to date.
func (b *Builder) Build() (string, bool, error) {
	cfg := b.Project.Config
	if cfg.Output.Type == "Library" {
		return "", false, fmt.Errorf("%s is a library; build the projects that use it, or check it with `den test`", cfg.Project.Name)
	}
	packages, err := b.prepare()
	if err != nil {
		return "", false, err
	}
	output := b.Project.Executable()
	key, err := b.cacheKey(packages)
	if err != nil {
		return "", false, err
	}
	keyFile, err := b.keyFile()
	if err != nil {
		return "", false, err
	}
	if !cfg.Build.Clean {
		if old, err := os.ReadFile(keyFile); err == nil && string(old) == key {
			if _, err := os.Stat(output); err == nil {
				fmt.Fprintf(b.Stdout, "%s %s is %s\n", cfg.Project.Name, cfg.Project.Version, style.Out.Green("up to date"))
				return output, true, nil
			}
		}
	}
	fmt.Fprintln(b.Stdout, style.Out.Status("Compiling", fmt.Sprintf("%s %s (%s)", cfg.Project.Name, cfg.Project.Version, b.Mode())))
	planPath, err := b.writePlan(packages, output)
	if err != nil {
		return "", false, err
	}
	if err := os.MkdirAll(filepath.Dir(output), 0o755); err != nil {
		return "", false, err
	}
	os.Remove(keyFile)
	if err := b.lynxc("build", "--plan", planPath, "--message-format", "json"); err != nil {
		return "", false, err
	}
	if err := os.WriteFile(keyFile, []byte(key), 0o644); err != nil {
		return "", false, err
	}
	fmt.Fprintln(b.Stdout, style.Out.Status("Finished", b.relative(output)))
	return output, false, nil
}

// Doc writes the HTML documentation of the project's modules (`lynxc doc`) into `doc`
// in the output directory, and returns its index.html. Libraries can be documented too.
func (b *Builder) Doc(private bool) (string, error) {
	packages, err := b.Dependencies()
	if err != nil {
		return "", err
	}
	cfg := b.Project.Config
	planPath, err := b.writePlan(packages, b.Project.Executable())
	if err != nil {
		return "", err
	}
	out := filepath.Join(filepath.Dir(b.Project.Executable()), "doc")
	fmt.Fprintln(b.Stdout, style.Out.Status("Documenting", fmt.Sprintf("%s %s", cfg.Project.Name, cfg.Project.Version)))
	args := []string{"doc", "--plan", planPath, "--output", out, "--title", cfg.Project.Name}
	if private {
		args = append(args, "--private")
	}
	// lynxc doc says where it wrote the pages; Den says it once, relative to the project.
	stdout := b.Stdout
	b.Stdout = io.Discard
	err = b.lynxc(args...)
	b.Stdout = stdout
	if err != nil {
		return "", err
	}
	index := filepath.Join(out, "index.html")
	fmt.Fprintln(b.Stdout, style.Out.Status("Finished", b.relative(index)))
	return index, nil
}

// BuildTests compiles a program that runs the project's `@Test` functions: all of them, or
// those SelectTests picks for `filter`.
func (b *Builder) BuildTests(filter string) (string, error) {
	packages, err := b.prepare()
	if err != nil {
		return "", err
	}
	tmp, err := b.Storage.Dir("tmp", storage.ProjectKey(b.Project.Dir))
	if err != nil {
		return "", err
	}
	output := filepath.Join(tmp, "tests")
	if os.PathSeparator == '\\' {
		output += ".exe"
	}
	planPath, err := b.writePlan(packages, output)
	if err != nil {
		return "", err
	}
	args := []string{"build", "--plan", planPath, "--test", "--message-format", "json"}
	if filter != "" {
		args = append(args, "--test-filter="+filter)
	}
	if err := b.lynxc(args...); err != nil {
		return "", err
	}
	return output, nil
}

// Test is a `@Test` function or method that `lynxc list-tests` found.
type Test struct {
	Name  string  `json:"name"`
	Owner *string `json:"owner"`
	File  string  `json:"file"`
	Line  int     `json:"line"`
}

// FullName is `Class.method` for a method.
func (t Test) FullName() string {
	if t.Owner != nil {
		return *t.Owner + "." + t.Name
	}
	return t.Name
}

// SelectTests keeps the tests called `filter` (`Class.method` for methods), or, when there
// is none, those whose name contains it, as `lynxc build --test-filter` does.
func SelectTests(tests []Test, filter string) []Test {
	var exact, partial []Test
	for _, t := range tests {
		if t.FullName() == filter {
			exact = append(exact, t)
		}
		if strings.Contains(t.FullName(), filter) {
			partial = append(partial, t)
		}
	}
	if len(exact) > 0 {
		return exact
	}
	return partial
}

// ListTests asks lynxc for the project's tests.
func (b *Builder) ListTests() ([]Test, error) {
	packages, err := b.prepare()
	if err != nil {
		return nil, err
	}
	planPath, err := b.writePlan(packages, b.Project.Executable())
	if err != nil {
		return nil, err
	}
	var stdout, stderr bytes.Buffer
	cmd := exec.Command(b.Compiler.Path, "list-tests", "--plan", planPath, "--color", style.Err.Flag())
	cmd.Stdout, cmd.Stderr = &stdout, &stderr
	err = cmd.Run()
	if stderr.Len() > 0 {
		b.Stderr.Write(stderr.Bytes())
	}
	if err != nil {
		return nil, exitError(err)
	}
	var listed struct {
		Version int    `json:"version"`
		Tests   []Test `json:"tests"`
	}
	if err := json.Unmarshal(stdout.Bytes(), &listed); err != nil || listed.Version != 1 {
		return nil, &InternalError{Message: "lynxc list-tests printed something Den cannot read"}
	}
	return listed.Tests, nil
}

func exitError(err error) error {
	var exit *exec.ExitError
	if errors.As(err, &exit) {
		if exit.ExitCode() == 2 {
			return &InternalError{Message: "lynxc failed; this is a bug in the compiler"}
		}
		return ErrCompile
	}
	return err
}

// lynxc runs the compiler and shows its diagnostics.
func (b *Builder) lynxc(args ...string) error {
	// lynxc's own messages (not its JSON diagnostics) reach Den's standard error.
	args = append(args, "--color", style.Err.Flag())
	cmd := exec.Command(b.Compiler.Path, args...)
	var stderr bytes.Buffer
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return err
	}
	cmd.Stderr = &stderr
	if err := cmd.Start(); err != nil {
		return err
	}
	scanner := bufio.NewScanner(stdout)
	scanner.Buffer(make([]byte, 1<<20), 1<<24)
	for scanner.Scan() {
		line := scanner.Text()
		var d Diagnostic
		if err := json.Unmarshal([]byte(line), &d); err != nil || d.Severity == "" {
			fmt.Fprintln(b.Stdout, line)
			continue
		}
		if d.Severity == "warning" && b.Project.Config != nil && !b.Project.Config.Build.Warnings {
			continue
		}
		if b.tasks != nil {
			b.tasks.place(&d)
		}
		fmt.Fprint(b.Stderr, d.Render(b.Project.Dir, style.Err))
	}
	err = cmd.Wait()
	if stderr.Len() > 0 {
		b.Stderr.Write(stderr.Bytes())
	}
	if err != nil {
		return exitError(err)
	}
	return nil
}

func (b *Builder) keyFile() (string, error) {
	dir, err := b.Storage.Dir("cache", "artifacts", storage.ProjectKey(b.Project.Dir))
	if err != nil {
		return "", err
	}
	return filepath.Join(dir, b.Mode()+".key"), nil
}

// cacheKey covers every input of a build (Architecture §9): the compiler and standard
// library (by version), target and mode, the project's files, the dependencies' files,
// and the environment variables that change what lynxc does.
func (b *Builder) cacheKey(packages []*deps.Package) (string, error) {
	cfg := b.Project.Config
	var key strings.Builder
	fmt.Fprintf(&key, "lynxc %s\ntarget %s\nmode %s\noutput %s\n", b.Compiler.Version, cfg.Compiler.Target, b.Mode(), b.Project.Executable())
	sources, err := deps.TreeHash(b.Project.Dir, cfg.Compiler.Output)
	if err != nil {
		return "", err
	}
	fmt.Fprintf(&key, "sources %s\n", sources)
	for _, pkg := range packages {
		hash := pkg.Hash
		if hash == "" {
			if hash, err = deps.TreeHash(pkg.Dir, pkg.Config.Compiler.Output); err != nil {
				return "", err
			}
		}
		fmt.Fprintf(&key, "package %s %s %s %s\n", pkg.Name, pkg.Version, pkg.Source, hash)
	}
	for _, name := range []string{"LYNX_CC", "LYNX_STDLIB", "CC"} {
		fmt.Fprintf(&key, "env %s=%s\n", name, os.Getenv(name))
	}
	sum := sha256.Sum256([]byte(key.String()))
	return hex.EncodeToString(sum[:]), nil
}

// Clean removes the build output and the project's cached build data.
func (b *Builder) Clean() error {
	output := b.Project.Path(b.Project.Config.Compiler.Output)
	if err := os.RemoveAll(output); err != nil {
		return err
	}
	key := storage.ProjectKey(b.Project.Dir)
	for _, dir := range []string{filepath.Join(b.Storage.Root, "cache", "artifacts", key), filepath.Join(b.Storage.Root, "tmp", key)} {
		if err := os.RemoveAll(dir); err != nil {
			return err
		}
	}
	return nil
}

func (b *Builder) relative(path string) string {
	if relative, err := filepath.Rel(b.Project.Dir, path); err == nil && !strings.HasPrefix(relative, "..") {
		return filepath.ToSlash(relative)
	}
	return path
}
