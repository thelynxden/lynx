package build

import (
	"cmp"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"unicode/utf8"

	"github.com/thelynxden/lynx/den/internal/config"
	"github.com/thelynxden/lynx/den/internal/storage"
	"github.com/thelynxden/lynx/den/internal/style"
	"github.com/thelynxden/lynx/den/internal/toolchain"
)

// The tasks of a project.lynxb (Architecture §8.4). Their code, the file's imports, and
// its `let` names become one Lynx module, whose program Den caches and runs once for each
// task.

// taskProgram is that module, with everything on the line it has in the build file.
type taskProgram struct {
	// file is the build file, which the module is compiled as.
	file string
	text strings.Builder
	// line and column are the end of the text.
	line, column int
	pieces       []piece
	// env has the values of the `let` names. The program reads them when it runs, so values
	// from the environment, which can be secrets, are in no file.
	env []string
	// path and key are the compiled program and what it was made from.
	path, key string
}

// piece is a part of the build file in the module: its first line can start in another
// column than in the build file.
type piece struct{ line, column, shift int }

func (p *taskProgram) write(text string) {
	p.text.WriteString(text)
	if i := strings.LastIndexByte(text, '\n'); i >= 0 {
		p.line += strings.Count(text, "\n")
		p.column = 1
		text = text[i+1:]
	}
	p.column += utf8.RuneCountInString(text)
}

// add writes code that starts at a place of the build file, after `before` and with
// `after` behind it. The places have to come in the build file's order.
func (p *taskProgram) add(line, column int, before, code, after string) {
	if p.line < line {
		p.write(strings.Repeat("\n", line-p.line))
	}
	p.write(before)
	p.pieces = append(p.pieces, piece{line: p.line, column: p.column, shift: column - p.column})
	p.write(code + after)
}

// place moves a diagnostic's labels from the module to the build file.
func (p *taskProgram) place(d *Diagnostic) {
	for i := range d.Labels {
		label := &d.Labels[i]
		if filepath.Clean(label.File) != filepath.Clean(p.file) {
			continue
		}
		shift := 0
		for _, piece := range p.pieces {
			if piece.line == label.Line && piece.column <= label.Column {
				shift = piece.shift
			}
		}
		label.Column = max(1, label.Column+shift)
	}
}

func newTaskProgram(path string, file *config.BuildFile) *taskProgram {
	p := &taskProgram{file: path, line: 1, column: 1}
	type part struct {
		line, column int
		add          func()
	}
	var parts []part
	for _, code := range file.Imports {
		parts = append(parts, part{code.Line, code.Column, func() { p.add(code.Line, code.Column, "", code.Text, " ") }})
	}
	var included []func()
	for i, let := range file.Lets {
		add := func() { p.let(i, let) }
		if let.Line == 0 {
			included = append(included, add)
		} else {
			parts = append(parts, part{let.Line, let.Column, add})
		}
	}
	var cases strings.Builder
	for i, task := range file.Tasks {
		if task.Run == nil {
			continue
		}
		name := fmt.Sprintf("__task%d", i)
		parts = append(parts, part{task.Run.Line, task.Run.Column, func() {
			p.add(task.Run.Line, task.Run.Column, "void "+name+"() {", task.Run.Text, "} ")
		}})
		fmt.Fprintf(&cases, "    if (args[0] == %q)\n    {\n        %s();\n        return 0;\n    }\n", task.Name, name)
	}
	// Imports, `let`s, and tasks can be in any order in the file.
	slices.SortStableFunc(parts, func(a, b part) int {
		return cmp.Or(a.line-b.line, a.column-b.column)
	})
	p.write(taskProgramStart)
	for _, part := range parts {
		part.add()
	}
	p.write("\n")
	for _, add := range included {
		add()
	}
	p.write(taskProgramEnd + "integer main(string[] args)\n{\n" + cases.String() + "    return 2;\n}\n")
	return p
}

// taskProgramStart and taskProgramEnd are what the module needs besides the build file's
// own code. Imports come first in a module.
const taskProgramStart = `import { environment as __environment } from "lynx:system"; import { parseInteger as __parseInteger } from "lynx:strings"; `

const taskProgramEnd = `
string[] __letList(string name)
{
    string[] items = new string[__parseInteger(__environment(name) ?? "0")];
    for (integer i = 0; i < items.length(); i++)
    {
        items[i] = __environment(name + "_" + i) ?? "";
    }
    return items;
}

`

func (p *taskProgram) let(index int, let config.Let) {
	variable := fmt.Sprintf("LYNXB_LET_%d", index)
	kind, value := "", ""
	switch v := let.Value.(type) {
	case string:
		kind, value = "string", fmt.Sprintf("__environment(%q) ?? \"\"", variable)
		p.env = append(p.env, variable+"="+v)
	case []string:
		kind, value = "string[]", fmt.Sprintf("__letList(%q)", variable)
		p.env = append(p.env, fmt.Sprintf("%s=%d", variable, len(v)))
		for i, item := range v {
			p.env = append(p.env, fmt.Sprintf("%s_%d=%s", variable, i, item))
		}
	case bool:
		kind, value = "boolean", strconv.FormatBool(v)
	case config.Number:
		kind, value = "integer", strings.TrimLeft(string(v[:len(v)-1]), "0")+string(v[len(v)-1:])
		if n, _ := strconv.ParseInt(string(v), 10, 64); n > 1<<31-1 {
			kind = "long"
			value += "L"
		}
	}
	line, column := let.Line, let.Column
	if line == 0 {
		line, column = p.line, p.column
	}
	p.add(line, column, "", fmt.Sprintf("final %s %s = %s;", kind, let.Name, value), " ")
}

// program compiles the tasks, unless it is cached: it is built again when their code, a
// module they import, or the compiler changes.
func (b *Builder) program() (*taskProgram, error) {
	if b.tasks != nil {
		return b.tasks, nil
	}
	p := newTaskProgram(filepath.Join(b.Project.Dir, config.LynxbName), b.Project.File)
	dir, err := b.Storage.Dir("cache", "artifacts", storage.ProjectKey(b.Project.Dir))
	if err != nil {
		return nil, err
	}
	p.path = filepath.Join(dir, "tasks")
	if os.PathSeparator == '\\' {
		p.path += ".exe"
	}
	source, depFile, keyFile := filepath.Join(dir, "tasks.lynx"), filepath.Join(dir, "tasks.deps"), filepath.Join(dir, "tasks.key")
	key := func() (string, error) {
		// The module stands for the build file, whose settings do not matter here.
		imported, err := b.scriptKey(depFile, p.file)
		sum := sha256.Sum256([]byte(imported + "\n" + p.text.String()))
		return hex.EncodeToString(sum[:]), err
	}
	old, _ := os.ReadFile(keyFile)
	if p.key, err = key(); err != nil || string(old) != p.key || !isFile(p.path) {
		fmt.Fprintln(b.Stdout, style.Out.Status("Compiling", "the tasks of "+config.LynxbName))
		os.Remove(keyFile)
		if err := os.WriteFile(source, []byte(p.text.String()), 0o644); err != nil {
			return nil, err
		}
		b.tasks = p
		err := b.lynxc("build", p.file, "--source", source, "-o", p.path, "--dep-file", depFile, "--message-format", "json")
		b.tasks = nil
		if err != nil {
			return nil, err
		}
		if err := b.checkImports(depFile); err != nil {
			return nil, err
		}
		if p.key, err = key(); err != nil {
			return nil, err
		}
		if err := os.WriteFile(keyFile, []byte(p.key), 0o644); err != nil {
			return nil, err
		}
	}
	b.tasks = p
	return p, nil
}

// CheckTasks finds errors in the code of a build file's tasks, for editors: `file` was read
// from a text for `path` that may not be saved.
func CheckTasks(compiler *toolchain.Compiler, path string, file *config.BuildFile) ([]Diagnostic, error) {
	p := newTaskProgram(path, file)
	dir, err := os.MkdirTemp("", "den-editor-")
	if err != nil {
		return nil, err
	}
	defer os.RemoveAll(dir)
	source := filepath.Join(dir, "tasks.lynx")
	if err := os.WriteFile(source, []byte(p.text.String()), 0o600); err != nil {
		return nil, err
	}
	// Exit code 1 means that there are errors, which are in the output.
	output, err := exec.Command(compiler.Path, "check", path, "--source", source, "--message-format", "json").Output()
	if err != nil && exitError(err) != ErrCompile {
		return nil, exitError(err)
	}
	var found []Diagnostic
	for line := range strings.Lines(string(output)) {
		var d Diagnostic
		if json.Unmarshal([]byte(line), &d) == nil && d.Severity != "" {
			p.place(&d)
			found = append(found, d)
		}
	}
	return found, nil
}

// checkImports makes sure that no module of the tasks is in the output directory, which
// `den clean` deletes.
func (b *Builder) checkImports(depFile string) error {
	files, err := os.ReadFile(depFile)
	if err != nil {
		return err
	}
	output := b.Project.Path(b.Project.Config.Compiler.Output)
	for file := range strings.Lines(string(files)) {
		file = strings.TrimSpace(file)
		if inside, err := filepath.Rel(output, file); err == nil && filepath.IsLocal(inside) {
			return fmt.Errorf("the tasks import %s, but `den clean` deletes %s; move the module to another directory", b.relative(file), b.Project.Config.Compiler.Output)
		}
	}
	return nil
}

// RunTask runs a task after the tasks it needs; the build can be one of them.
func (b *Builder) RunTask(name string) error {
	task, err := b.Project.File.Task(name)
	if err != nil {
		return err
	}
	if b.ran[name] {
		return nil
	}
	if err := b.runBefore(name); err != nil {
		return err
	}
	if b.ran == nil {
		b.ran = map[string]bool{}
	}
	b.ran[name] = true
	if task.Run == nil {
		return nil
	}
	return b.runCode(task)
}

// runBefore runs what the task `name`, or the build, waits for. The build file has no
// cycles: evaluating it checks that.
func (b *Builder) runBefore(name string) error {
	for _, earlier := range b.Project.File.RunsAfter(name) {
		var err error
		if earlier == "build" {
			_, _, err = b.Build()
		} else {
			err = b.RunTask(earlier)
		}
		if err != nil {
			return err
		}
	}
	return nil
}

// runCode runs a task's code, unless it is up to date.
func (b *Builder) runCode(task config.FileTask) error {
	p, err := b.program()
	if err != nil {
		return err
	}
	dir, err := b.Storage.Dir("cache", "artifacts", storage.ProjectKey(b.Project.Dir))
	if err != nil {
		return err
	}
	keyFile := filepath.Join(dir, "task-"+task.Name+".key")
	incremental := len(task.Inputs)+len(task.Outputs) > 0
	key := ""
	if incremental {
		if key, err = b.taskKey(p, task); err != nil {
			return err
		}
		if old, err := os.ReadFile(keyFile); err == nil && string(old) == key && b.missingOutput(task) == "" {
			fmt.Fprintf(b.Stdout, "Task %s is %s\n", task.Name, style.Out.Green("up to date"))
			return nil
		}
		os.Remove(keyFile)
	}
	if err := b.announce("The tasks of " + config.LynxbName + " are programs; they"); err != nil {
		return err
	}
	fmt.Fprintln(b.Stdout, style.Out.Status("Running", "task "+task.Name))
	cmd := exec.Command(p.path, task.Name)
	cmd.Dir, cmd.Stdin, cmd.Stdout, cmd.Stderr = b.Project.Dir, os.Stdin, b.Stdout, b.Stderr
	cmd.Env = append(os.Environ(), p.env...)
	if err := cmd.Run(); err != nil {
		return fmt.Errorf("task `%s` failed", task.Name)
	}
	if output := b.missingOutput(task); output != "" {
		return fmt.Errorf("task `%s` finished without writing %q, one of its `outputs`", task.Name, output)
	}
	if incremental {
		return os.WriteFile(keyFile, []byte(key), 0o644)
	}
	return nil
}

func (b *Builder) missingOutput(task config.FileTask) string {
	for _, output := range task.Outputs {
		if _, err := os.Stat(b.Project.Path(output)); err != nil {
			return output
		}
	}
	return ""
}

// taskKey covers what a task's result depends on: its code, the `let` values, and the
// files it reads, also those below a directory.
func (b *Builder) taskKey(p *taskProgram, task config.FileTask) (string, error) {
	hash := sha256.New()
	fmt.Fprintf(hash, "%s\n%q\n%q\n%q\n", p.key, p.env, task.Inputs, task.Outputs)
	for _, input := range task.Inputs {
		err := filepath.WalkDir(b.Project.Path(input), func(path string, entry fs.DirEntry, err error) error {
			if err != nil || entry.IsDir() {
				return err
			}
			data, err := os.ReadFile(path)
			fmt.Fprintf(hash, "%q %x\n", b.relative(path), sha256.Sum256(data))
			return err
		})
		if errors.Is(err, fs.ErrNotExist) {
			return "", fmt.Errorf("task `%s` has the input %q, which does not exist", task.Name, input)
		}
		if err != nil {
			return "", err
		}
	}
	return hex.EncodeToString(hash.Sum(nil)), nil
}
