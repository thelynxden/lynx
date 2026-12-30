package build

import (
	"bufio"
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"

	"github.com/thelynxden/lynx/den/internal/config"
	"github.com/thelynxden/lynx/den/internal/storage"
	"github.com/thelynxden/lynx/den/internal/style"
)

// Configure runs the project's build file (Architecture §8.2): compiles it with lynxc
// into a program cached in storage, runs it, and reads the configuration it prints. The
// program is built again when the build file, a module it imports, or the compiler
// changes.
func (b *Builder) Configure() error {
	p := b.Project
	name := filepath.Base(p.Script)
	dir, err := b.Storage.Dir("cache", "artifacts", storage.ProjectKey(p.Dir))
	if err != nil {
		return err
	}
	program := filepath.Join(dir, "build-script")
	if os.PathSeparator == '\\' {
		program += ".exe"
	}
	depFile := filepath.Join(dir, "build-script.deps")
	keyFile := filepath.Join(dir, "build-script.key")
	old, _ := os.ReadFile(keyFile)
	if key, err := b.scriptKey(depFile); err != nil || string(old) != key || !isFile(program) {
		fmt.Fprintln(b.Stdout, style.Out.Status("Compiling", name))
		os.Remove(keyFile)
		if err := b.lynxc("build", "--build-script", p.Script, "-o", program, "--dep-file", depFile, "--message-format", "json"); err != nil {
			return err
		}
		key, err := b.scriptKey(depFile)
		if err != nil {
			return err
		}
		if err := os.WriteFile(keyFile, []byte(key), 0o644); err != nil {
			return err
		}
	}
	if err := b.announce(name); err != nil {
		return err
	}
	var stdout bytes.Buffer
	cmd := exec.Command(program)
	cmd.Dir, cmd.Stdout, cmd.Stderr = p.Dir, &stdout, b.Stderr
	if err := cmd.Run(); err != nil {
		return fmt.Errorf("%s failed: %v", name, err)
	}
	// The configuration is the last line; anything `build` printed before it is shown.
	text := strings.TrimRight(stdout.String(), "\r\n")
	before, last := "", text
	if i := strings.LastIndexByte(text, '\n'); i >= 0 {
		before, last = text[:i+1], text[i+1:]
	}
	fmt.Fprint(b.Stdout, before)
	cfg, tasks, err := config.FromBuild(p.Script, []byte(strings.TrimSpace(last)))
	if err != nil {
		return err
	}
	if _, err := order(tasks); err != nil {
		return &config.Error{File: p.Script, Message: err.Error()}
	}
	p.Config, p.Tasks, p.Program = cfg, tasks, program
	return nil
}

// announce says, the first time a project's build file runs, that it is code Den runs.
func (b *Builder) announce(name string) error {
	dir, err := b.Storage.Dir("metadata", storage.ProjectKey(b.Project.Dir))
	if err != nil {
		return err
	}
	marker := filepath.Join(dir, "build-script-ran")
	if isFile(marker) {
		return nil
	}
	fmt.Fprintf(b.Stderr, "%s Den runs %s, a program, to configure this project; it can do anything you can, so build only projects you trust\n", style.Err.Yellow("note:"), name)
	return os.WriteFile(marker, nil, 0o644)
}

// scriptKey covers what the build file's program is made from: the compiler, the
// environment it reads, and the files lynxc listed in `depFile`.
func (b *Builder) scriptKey(depFile string) (string, error) {
	files, err := os.ReadFile(depFile)
	if err != nil {
		return "", err
	}
	var key strings.Builder
	fmt.Fprintf(&key, "lynxc %s\n", b.Compiler.Version)
	for _, name := range []string{"LYNX_CC", "LYNX_STDLIB", "CC"} {
		fmt.Fprintf(&key, "env %s=%s\n", name, os.Getenv(name))
	}
	scanner := bufio.NewScanner(bytes.NewReader(files))
	for scanner.Scan() {
		data, err := os.ReadFile(scanner.Text())
		if err != nil {
			return "", err
		}
		fmt.Fprintf(&key, "%x %s\n", sha256.Sum256(data), scanner.Text())
	}
	sum := sha256.Sum256([]byte(key.String()))
	return hex.EncodeToString(sum[:]), nil
}

// order puts tasks after the tasks they depend on, keeping the build file's order where
// it can. Unknown dependencies, duplicate names, and cycles are errors.
func order(tasks []config.Task) ([]config.Task, error) {
	byName := map[string]config.Task{}
	for _, task := range tasks {
		if _, ok := byName[task.Name]; ok {
			return nil, fmt.Errorf("task `%s` is registered twice", task.Name)
		}
		byName[task.Name] = task
	}
	const visiting, done = 1, 2
	state := map[string]int{}
	var ordered []config.Task
	var path []string
	var visit func(task config.Task) error
	visit = func(task config.Task) error {
		switch state[task.Name] {
		case done:
			return nil
		case visiting:
			start := 0
			for path[start] != task.Name {
				start++
			}
			cycle := append(append([]string{}, path[start:]...), task.Name)
			return fmt.Errorf("tasks depend on each other in a cycle: %s", strings.Join(cycle, " -> "))
		}
		state[task.Name] = visiting
		path = append(path, task.Name)
		for _, name := range task.DependsOn {
			next, ok := byName[name]
			if !ok {
				return fmt.Errorf("task `%s` depends on `%s`, which is not a task", task.Name, name)
			}
			if err := visit(next); err != nil {
				return err
			}
		}
		path = path[:len(path)-1]
		state[task.Name] = done
		ordered = append(ordered, task)
		return nil
	}
	for _, task := range tasks {
		if err := visit(task); err != nil {
			return nil, err
		}
	}
	return ordered, nil
}

// runTasks runs the build file's tasks in dependency order, each as its own run of the
// build file's program; the first failure stops the build.
func (b *Builder) runTasks() error {
	if b.Project.File != nil {
		for _, task := range b.Project.File.Tasks {
			if task.BeforeBuild {
				return &config.Error{
					File: filepath.Join(b.Project.Dir, config.LynxbName), Line: task.Line, Column: task.Column,
					Message: fmt.Sprintf("Den cannot run the tasks of a build file yet, and task `%s` belongs to every build", task.Name),
				}
			}
		}
		return nil
	}
	tasks, err := order(b.Project.Tasks)
	if err != nil {
		return err
	}
	for _, task := range tasks {
		fmt.Fprintln(b.Stdout, style.Out.Status("Running", "task "+task.Name))
		cmd := exec.Command(b.Project.Program, "run", task.Name)
		cmd.Dir, cmd.Stdin, cmd.Stdout, cmd.Stderr = b.Project.Dir, os.Stdin, b.Stdout, b.Stderr
		if err := cmd.Run(); err != nil {
			return fmt.Errorf("task `%s` failed, so the build stopped", task.Name)
		}
	}
	return nil
}

func isFile(path string) bool {
	info, err := os.Stat(path)
	return err == nil && !info.IsDir()
}
