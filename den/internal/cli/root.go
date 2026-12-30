// Package cli defines Den's command-line interface (docs/TASKS.md Phase 17).
package cli

import (
	"bufio"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"

	"github.com/spf13/cobra"
	"github.com/thelynxden/lynx/den/internal/build"
	"github.com/thelynxden/lynx/den/internal/config"
	"github.com/thelynxden/lynx/den/internal/deps"
	"github.com/thelynxden/lynx/den/internal/project"
	"github.com/thelynxden/lynx/den/internal/registry"
	"github.com/thelynxden/lynx/den/internal/settings"
	"github.com/thelynxden/lynx/den/internal/storage"
	"github.com/thelynxden/lynx/den/internal/style"
	"github.com/thelynxden/lynx/den/internal/toolchain"
)

// ExitError ends Den with a program's own exit code (from `den run` and `den test`).
type ExitError struct {
	Code int
}

func (e *ExitError) Error() string { return fmt.Sprintf("exit code %d", e.Code) }

// NewRootCommand returns the `den` command.
func NewRootCommand(version string) *cobra.Command {
	root := &cobra.Command{
		Use:           "den",
		Short:         "Den is the Lynx package manager and build orchestrator",
		Version:       version,
		SilenceUsage:  true,
		SilenceErrors: true,
	}
	color := root.PersistentFlags().String("color", "auto", "when to color output: auto, always, or never (auto honors NO_COLOR and CLICOLOR_FORCE)")
	root.PersistentPreRunE = func(cmd *cobra.Command, _ []string) error {
		if !cmd.Flags().Changed("color") {
			// A mistake in the file is shown by the commands that need more than colors.
			if value, err := settings.Value("color"); err == nil {
				*color = value
			}
		}
		return style.Configure(*color)
	}
	root.AddCommand(
		newCommand(),
		buildCommand(version),
		runCommand(version),
		testCommand(version),
		cleanCommand(version),
		taskCommand(version),
		tasksCommand(),
		migrateCommand(version),
		fmtCommand(version),
		editorCommand(version),
		addCommand(),
		removeCommand(),
		updateCommand(),
		publishCommand(),
		configCommand(),
		loginCommand(),
		logoutCommand(),
		whoamiCommand(),
		metadataCommand(),
		docCommand(version),
	)
	return root
}

// Execute runs Den with the process's arguments and returns its exit code: 0, 1 for
// errors, 2 when the compiler failed, or the program's own code for `run` and `test`.
func Execute(version string) int {
	// Colors for errors found before the flags are read; `--color` then decides.
	style.Configure("auto")
	err := NewRootCommand(version).Execute()
	if err == nil {
		return 0
	}
	var exit *ExitError
	if errors.As(err, &exit) {
		return exit.Code
	}
	if !errors.Is(err, build.ErrCompile) {
		fmt.Fprintln(os.Stderr, style.Err.Error(err.Error()))
	}
	var internal *build.InternalError
	if errors.As(err, &internal) {
		return 2
	}
	return 1
}

func newCommand() *cobra.Command {
	var library bool
	cmd := &cobra.Command{
		Use:   "new <name>",
		Short: "Create a new project in a directory called <name>",
		Args:  cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			name := args[0]
			if err := project.Create(name, filepath.Base(name), library); err != nil {
				return err
			}
			kind := "application"
			if library {
				kind = "library"
			}
			fmt.Fprintln(cmd.OutOrStdout(), style.Out.Status("Created", fmt.Sprintf("%s `%s`", kind, filepath.Base(name))))
			return nil
		},
	}
	cmd.Flags().BoolVar(&library, "library", false, "create a library, for other projects to use")
	return cmd
}

// session is what most commands need: the project, its storage, and a resolver.
type session struct {
	project  *project.Project
	storage  *storage.Storage
	resolver *deps.Resolver
}

func open(cmd *cobra.Command) (*session, error) {
	dir, err := os.Getwd()
	if err != nil {
		return nil, err
	}
	// Only the commands that build have the flag.
	profile := ""
	if flag := cmd.Flags().Lookup("profile"); flag != nil {
		profile = flag.Value.String()
	}
	p, err := project.Find(dir, profile)
	if err != nil {
		return nil, err
	}
	s, err := storage.Default(p.Dir, p.Config)
	if err != nil {
		return nil, err
	}
	resolver := &deps.Resolver{
		ProjectDir: p.Dir,
		Storage:    s,
		Registry:   registry.FromEnvironment,
		Progress: func(message string) {
			verb, rest, _ := strings.Cut(message, " ")
			fmt.Fprintln(cmd.OutOrStdout(), style.Out.Status(verb, rest))
		},
	}
	return &session{project: p, storage: s, resolver: resolver}, nil
}

func (s *session) builder(cmd *cobra.Command, version string, release bool) (*build.Builder, error) {
	compiler, err := toolchain.Locate(version)
	if err != nil {
		return nil, err
	}
	b := &build.Builder{
		Project:  s.project,
		Storage:  s.storage,
		Compiler: compiler,
		Resolver: s.resolver,
		Release:  release,
		Stdout:   cmd.OutOrStdout(),
		Stderr:   cmd.ErrOrStderr(),
	}
	if s.project.Script != "" && s.project.Config == nil {
		if err := b.Configure(); err != nil {
			return nil, err
		}
	}
	return b, nil
}

// openFixed is `open` for the commands that edit or publish the project file, which has to
// be readable without running it.
func openFixed(cmd *cobra.Command) (*session, error) {
	s, err := open(cmd)
	if err == nil && s.project.Script != "" {
		return nil, fmt.Errorf("%s configures this project; `den %s` works with %s and lynx.yaml, so make the change in the build file", project.BuildScript, cmd.Name(), config.LynxbName)
	}
	return s, err
}

// profileFlag adds --profile, which `open` reads.
func profileFlag(cmd *cobra.Command) {
	cmd.Flags().String("profile", "", "apply this profile of project.lynxb")
}

func buildCommand(version string) *cobra.Command {
	var release bool
	cmd := &cobra.Command{
		Use:   "build",
		Short: "Compile the project",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			s, err := open(cmd)
			if err != nil {
				return err
			}
			b, err := s.builder(cmd, version, release)
			if err != nil {
				return err
			}
			if err := suggestMigration(cmd, s); err != nil {
				return err
			}
			_, _, err = b.Build()
			return err
		},
	}
	cmd.Flags().BoolVar(&release, "release", false, "build with Release optimization, whatever the project says")
	profileFlag(cmd)
	return cmd
}

func taskCommand(version string) *cobra.Command {
	cmd := &cobra.Command{
		Use:   "task <name>",
		Short: "Run a task of project.lynxb, after the tasks it needs",
		Args:  cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			s, err := open(cmd)
			if err != nil {
				return err
			}
			if s.project.File == nil {
				return errNoTasks
			}
			b, err := s.builder(cmd, version, false)
			if err != nil {
				return err
			}
			return b.RunTask(args[0])
		},
	}
	profileFlag(cmd)
	return cmd
}

var errNoTasks = fmt.Errorf("only a project with %s has tasks to run by name", config.LynxbName)

func tasksCommand() *cobra.Command {
	return &cobra.Command{
		Use:   "tasks",
		Short: "List the tasks of project.lynxb",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			s, err := open(cmd)
			if err != nil {
				return err
			}
			if s.project.File == nil {
				return errNoTasks
			}
			out := cmd.OutOrStdout()
			tasks := s.project.File.Tasks
			if len(tasks) == 0 {
				fmt.Fprintln(out, "This project has no tasks")
			}
			width := 0
			for _, task := range tasks {
				width = max(width, len(task.Name))
			}
			for _, task := range tasks {
				line := fmt.Sprintf("%-*s  %s", width, task.Name, task.Description)
				if task.BeforeBuild {
					line += " (in every build)"
				}
				fmt.Fprintln(out, strings.TrimRight(line, " "))
			}
			return nil
		},
	}
}

func migrateCommand(version string) *cobra.Command {
	return &cobra.Command{
		Use:   "migrate",
		Short: "Turn lynx.yaml or lynx.build.lynx into project.lynxb",
		Long: "Turn the project's lynx.yaml or lynx.build.lynx into project.lynxb, with the same " +
			"settings. Comments of lynx.yaml stay. The code of a lynx.build.lynx's tasks has to " +
			"be moved by hand: the old file stays as lynx.build.lynx.old for that.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			s, err := open(cmd)
			if err != nil {
				return err
			}
			out := cmd.OutOrStdout()
			p := s.project
			if p.File != nil {
				fmt.Fprintln(out, "This project has "+config.LynxbName+" already")
				return nil
			}
			target := filepath.Join(p.Dir, config.LynxbName)
			if p.Script == "" {
				path := filepath.Join(p.Dir, config.FileName)
				data, err := os.ReadFile(path)
				if err != nil {
					return err
				}
				text, err := config.MigrateYAML(path, data)
				if err != nil {
					return err
				}
				if err := os.WriteFile(target, text, 0o644); err != nil {
					return err
				}
				if err := os.Remove(path); err != nil {
					return err
				}
				fmt.Fprintln(out, style.Out.Status("Migrated", config.FileName+" to "+config.LynxbName))
				return nil
			}
			if ignored := filepath.Join(p.Dir, config.FileName); fileExists(ignored) {
				return fmt.Errorf("this project also has a lynx.yaml, which Den ignores because of %s; delete it first", project.BuildScript)
			}
			old := project.BuildScript + ".old"
			if fileExists(filepath.Join(p.Dir, old)) {
				return fmt.Errorf("%s exists already; move it away first", old)
			}
			// Its settings are known once it ran.
			if _, err := s.builder(cmd, version, false); err != nil {
				return err
			}
			text, err := config.MigrateBuild(p.Config, p.Tasks, old)
			if err != nil {
				return err
			}
			if err := os.WriteFile(target, text, 0o644); err != nil {
				return err
			}
			if err := os.Rename(p.Script, filepath.Join(p.Dir, old)); err != nil {
				return err
			}
			fmt.Fprintln(out, style.Out.Status("Migrated", project.BuildScript+" to "+config.LynxbName))
			if len(p.Tasks) > 0 {
				fmt.Fprintf(out, "Move the code of its tasks from %s into the `run` blocks; until then, they stop the build\n", old)
			}
			return nil
		},
	}
}

func fileExists(path string) bool {
	_, err := os.Stat(path)
	return err == nil
}

// suggestMigration says, once for each project, that its file has a successor.
func suggestMigration(cmd *cobra.Command, s *session) error {
	if s.project.File != nil {
		return nil
	}
	dir, err := s.storage.Dir("metadata", storage.ProjectKey(s.project.Dir))
	if err != nil {
		return err
	}
	marker := filepath.Join(dir, "migration-suggested")
	if fileExists(marker) {
		return nil
	}
	name := config.FileName
	if s.project.Script != "" {
		name = project.BuildScript
	}
	fmt.Fprintf(cmd.ErrOrStderr(), "%s %s replaces %s, which a later version of Den will not read; `den migrate` turns one into the other\n", style.Err.Yellow("note:"), config.LynxbName, name)
	return os.WriteFile(marker, nil, 0o644)
}

func docCommand(version string) *cobra.Command {
	var private bool
	cmd := &cobra.Command{
		Use:   "doc",
		Short: "Write HTML documentation of the project from its LynxDoc comments",
		Long: "Write HTML documentation of the project's modules, from their /** ... */ " +
			"comments, into doc in the build output directory. Exported declarations and " +
			"their public members are documented; --private documents everything.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			s, err := open(cmd)
			if err != nil {
				return err
			}
			b, err := s.builder(cmd, version, false)
			if err != nil {
				return err
			}
			_, err = b.Doc(private)
			return err
		},
	}
	cmd.Flags().BoolVar(&private, "private", false, "document what is not exported, and private members, too")
	return cmd
}

func metadataCommand() *cobra.Command {
	return &cobra.Command{
		Use:   "metadata",
		Short: "Print the project's entry module and packages as JSON, for editors",
		Long: "Print the project's entry module and the packages it can import, with their " +
			"directories, as JSON. The Lynx language server reads it to resolve imports. " +
			"Dependencies are fetched if needed; nothing is built.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			s, err := open(cmd)
			if err != nil {
				return err
			}
			b := &build.Builder{
				Project:  s.project,
				Storage:  s.storage,
				Resolver: s.resolver,
				Stdout:   cmd.ErrOrStderr(),
				Stderr:   cmd.ErrOrStderr(),
			}
			metadata, err := b.Metadata()
			if err != nil {
				return err
			}
			data, err := json.MarshalIndent(metadata, "", "  ")
			if err != nil {
				return err
			}
			_, err = fmt.Fprintln(cmd.OutOrStdout(), string(data))
			return err
		},
	}
}

// execute runs a built program, forwarding its standard streams and exit code.
func execute(cmd *cobra.Command, path string, args []string) error {
	program := exec.Command(path, args...)
	program.Stdin = cmd.InOrStdin()
	program.Stdout = cmd.OutOrStdout()
	program.Stderr = cmd.ErrOrStderr()
	err := program.Run()
	var exit *exec.ExitError
	if errors.As(err, &exit) {
		return &ExitError{Code: exit.ExitCode()}
	}
	return err
}

// summary matches the last line of lynx:testing's TestRunner.
var summary = regexp.MustCompile(`^\d+ tests, \d+ passed, (\d+) failed$`)

// colorTestLine colors the lines TestRunner prints: PASS green, FAIL red, and the summary
// by whether anything failed. Other output of the tests stays as it is.
func colorTestLine(line string) string {
	st := style.Out
	switch {
	case strings.HasPrefix(line, "PASS "):
		return st.Green("PASS") + line[4:]
	case strings.HasPrefix(line, "FAIL "):
		return st.Red("FAIL") + line[4:]
	}
	if m := summary.FindStringSubmatch(line); m != nil {
		if m[1] == "0" {
			return st.Green(line)
		}
		return st.Red(line)
	}
	return line
}

// executeTests runs a test program like execute, coloring its report on a terminal.
func executeTests(cmd *cobra.Command, path string) error {
	if !style.Out.On() {
		return execute(cmd, path, nil)
	}
	program := exec.Command(path)
	program.Stdin = cmd.InOrStdin()
	program.Stderr = cmd.ErrOrStderr()
	stdout, err := program.StdoutPipe()
	if err != nil {
		return err
	}
	if err := program.Start(); err != nil {
		return err
	}
	reader := bufio.NewReader(stdout)
	out := cmd.OutOrStdout()
	for {
		line, err := reader.ReadString('\n')
		if line != "" {
			text := strings.TrimRight(line, "\r\n")
			io.WriteString(out, colorTestLine(text)+line[len(text):])
		}
		if err != nil {
			break
		}
	}
	err = program.Wait()
	var exit *exec.ExitError
	if errors.As(err, &exit) {
		return &ExitError{Code: exit.ExitCode()}
	}
	return err
}

func runCommand(version string) *cobra.Command {
	var release bool
	cmd := &cobra.Command{
		Use:   "run [-- arguments...]",
		Short: "Build the project, then run it with the arguments",
		RunE: func(cmd *cobra.Command, args []string) error {
			s, err := open(cmd)
			if err != nil {
				return err
			}
			b, err := s.builder(cmd, version, release)
			if err != nil {
				return err
			}
			if err := suggestMigration(cmd, s); err != nil {
				return err
			}
			path, _, err := b.Build()
			if err != nil {
				return err
			}
			return execute(cmd, path, args)
		},
	}
	cmd.Flags().BoolVar(&release, "release", false, "build with Release optimization")
	profileFlag(cmd)
	return cmd
}

func testCommand(version string) *cobra.Command {
	var release, list bool
	cmd := &cobra.Command{
		Use:   "test [name]",
		Short: "Run the project's @Test functions and methods",
		Long: "Run the project's @Test functions and methods: all of them, or the one called <name>\n" +
			"(Class.method for methods), or else those whose names contain it.",
		Args: cobra.MaximumNArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			s, err := open(cmd)
			if err != nil {
				return err
			}
			b, err := s.builder(cmd, version, release)
			if err != nil {
				return err
			}
			tests, err := b.ListTests()
			if err != nil {
				return err
			}
			out := cmd.OutOrStdout()
			if list {
				return printTests(out, s.project, tests)
			}
			if len(tests) == 0 {
				fmt.Fprintln(out, style.Out.Yellow("No tests")+": mark functions with @Test from lynx:testing")
				return nil
			}
			filter := ""
			if len(args) == 1 && args[0] != "" {
				filter = args[0]
				if tests = build.SelectTests(tests, filter); len(tests) == 0 {
					return fmt.Errorf("no test is called `%s`", filter)
				}
			}
			plural := "s"
			if len(tests) == 1 {
				plural = ""
			}
			fmt.Fprintln(out, style.Out.Status("Running", fmt.Sprintf("%d test%s of %s", len(tests), plural, s.project.Config.Project.Name)))
			path, err := b.BuildTests(filter)
			if err != nil {
				return err
			}
			return executeTests(cmd, path)
		},
	}
	cmd.Flags().BoolVar(&release, "release", false, "build the tests with Release optimization")
	profileFlag(cmd)
	cmd.Flags().BoolVar(&list, "list", false, "print the tests and where they are as JSON, for editors, and run nothing")
	return cmd
}

// printTests writes `{"version":1,"tests":[{"name":"Suite.works","file":"...","line":3}]}`,
// with absolute paths.
func printTests(out io.Writer, p *project.Project, tests []build.Test) error {
	type listed struct {
		Name string `json:"name"`
		File string `json:"file"`
		Line int    `json:"line"`
	}
	all := []listed{}
	for _, t := range tests {
		file := filepath.Join(filepath.Dir(p.Entry()), filepath.FromSlash(t.File))
		all = append(all, listed{Name: t.FullName(), File: file, Line: t.Line})
	}
	data, err := json.MarshalIndent(map[string]any{"version": 1, "tests": all}, "", "  ")
	if err != nil {
		return err
	}
	_, err = fmt.Fprintln(out, string(data))
	return err
}

func cleanCommand(version string) *cobra.Command {
	cmd := &cobra.Command{
		Use:   "clean",
		Short: "Delete the build output and cached build data",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			s, err := open(cmd)
			if err != nil {
				return err
			}
			b := &build.Builder{Project: s.project, Storage: s.storage}
			if s.project.Script != "" {
				// The output directory is the build file's to say.
				if b, err = s.builder(cmd, version, false); err != nil {
					return err
				}
			}
			if err := b.Clean(); err != nil {
				return err
			}
			fmt.Fprintln(cmd.OutOrStdout(), style.Out.Status("Removed", s.project.Config.Compiler.Output))
			return nil
		},
	}
	// A profile can have an output directory of its own.
	profileFlag(cmd)
	return cmd
}

// editConfig changes the project file, then resolves the dependencies again; when that
// fails, the file is put back.
func editConfig(s *session, change func(config.Format, []byte) ([]byte, error)) error {
	format := config.YAML
	if s.project.File != nil {
		format = config.Lynxb
	}
	path := filepath.Join(s.project.Dir, format.Name)
	before, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	after, err := change(format, before)
	if err != nil {
		return err
	}
	cfg, err := format.Parse(path, after)
	if err != nil {
		return err
	}
	if err := os.WriteFile(path, after, 0o644); err != nil {
		return err
	}
	_, lock, err := s.resolver.Resolve(cfg, nil)
	if err == nil {
		err = lock.Write(s.project.Dir)
	}
	if err != nil {
		os.WriteFile(path, before, 0o644)
		return err
	}
	return nil
}

func addCommand() *cobra.Command {
	var path, git, tag, commit string
	cmd := &cobra.Command{
		Use:   "add <name>[@version]",
		Short: "Add a dependency from the registry, a directory (--path), or git (--git)",
		Args:  cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			s, err := openFixed(cmd)
			if err != nil {
				return err
			}
			name, version, _ := strings.Cut(args[0], "@")
			dep := config.Dependency{Name: name, Version: version, Path: path, Git: git, Tag: tag, Commit: commit}
			if path == "" && git == "" && version == "" {
				client, err := registry.FromEnvironment()
				if err != nil {
					return err
				}
				index, err := client.Index(name)
				if err != nil {
					return err
				}
				latest, ok := index.Latest()
				if !ok {
					return fmt.Errorf("the registry has no versions of `%s`", name)
				}
				dep.Version = latest
			}
			if err := editConfig(s, func(format config.Format, data []byte) ([]byte, error) { return format.Add(data, dep) }); err != nil {
				return err
			}
			what := dep.Version
			switch {
			case path != "":
				what = "from " + path
			case git != "":
				what = "from " + git
			}
			fmt.Fprintln(cmd.OutOrStdout(), style.Out.Status("Added", name+" "+what))
			return nil
		},
	}
	cmd.Flags().StringVar(&path, "path", "", "a local directory with the package")
	cmd.Flags().StringVar(&git, "git", "", "a git repository with the package")
	cmd.Flags().StringVar(&tag, "tag", "", "the git tag to use")
	cmd.Flags().StringVar(&commit, "commit", "", "the git commit to use")
	return cmd
}

func removeCommand() *cobra.Command {
	return &cobra.Command{
		Use:   "remove <name>",
		Short: "Remove a dependency",
		Args:  cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			s, err := openFixed(cmd)
			if err != nil {
				return err
			}
			if err := editConfig(s, func(format config.Format, data []byte) ([]byte, error) { return format.Remove(data, args[0]) }); err != nil {
				return err
			}
			fmt.Fprintln(cmd.OutOrStdout(), style.Out.Status("Removed", args[0]))
			return nil
		},
	}
}

func updateCommand() *cobra.Command {
	return &cobra.Command{
		Use:   "update [name]",
		Short: "Move registry dependencies (or one) to their latest versions, and resolve again",
		Args:  cobra.MaximumNArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			s, err := openFixed(cmd)
			if err != nil {
				return err
			}
			if len(args) == 1 {
				found := false
				for _, dep := range s.project.Config.Dependencies {
					found = found || dep.Name == args[0]
				}
				if !found {
					return fmt.Errorf("the project has no dependency `%s`", args[0])
				}
			}
			changes := map[string]string{}
			for _, dep := range s.project.Config.Dependencies {
				if dep.Kind() != "registry" || (len(args) == 1 && dep.Name != args[0]) {
					continue
				}
				client, err := registry.FromEnvironment()
				if err != nil {
					return err
				}
				index, err := client.Index(dep.Name)
				if err != nil {
					return err
				}
				if latest, ok := index.Latest(); ok && latest != dep.Version {
					changes[dep.Name] = latest
				}
			}
			err = editConfig(s, func(format config.Format, data []byte) ([]byte, error) {
				for name, version := range changes {
					var err error
					if data, err = format.SetVersion(data, name, version); err != nil {
						return nil, err
					}
				}
				return data, nil
			})
			if err != nil {
				return err
			}
			out := cmd.OutOrStdout()
			if len(changes) == 0 {
				fmt.Fprintln(out, "Dependencies are "+style.Out.Green("up to date"))
			}
			for _, dep := range s.project.Config.Dependencies {
				if version, ok := changes[dep.Name]; ok {
					fmt.Fprintln(out, style.Out.Status("Updated", fmt.Sprintf("%s %s -> %s", dep.Name, dep.Version, version)))
				}
			}
			return nil
		},
	}
}

func publishCommand() *cobra.Command {
	return &cobra.Command{
		Use:   "publish",
		Short: "Publish this library to the registry (after `den login`)",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			s, err := openFixed(cmd)
			if err != nil {
				return err
			}
			cfg := s.project.Config
			if cfg.Output.Type != "Library" {
				return fmt.Errorf("only libraries can be published: set `output.type = library` in %s, or `Output: Type: Library` in lynx.yaml", config.LynxbName)
			}
			var requirements []registry.Requirement
			for _, dep := range cfg.Dependencies {
				if dep.Kind() != "registry" {
					return fmt.Errorf("a published package can only depend on registry packages, but `%s` comes from a %s", dep.Name, dep.Kind())
				}
				requirements = append(requirements, registry.Requirement{Name: dep.Name, Version: dep.Version})
			}
			client, err := registry.FromEnvironment()
			if err != nil {
				return err
			}
			// The registry reads lynx.yaml, as every version of Den can.
			var manifest map[string][]byte
			if s.project.File != nil {
				data, err := config.PackageYAML(cfg)
				if err != nil {
					return err
				}
				manifest = map[string][]byte{config.FileName: data, config.LynxbName: nil}
			}
			archive, err := registry.Pack(s.project.Dir, cfg.Compiler.Output, manifest)
			if err != nil {
				return err
			}
			if err := client.Publish(cfg.Project.Name, cfg.Project.Version, archive, requirements); err != nil {
				return err
			}
			fmt.Fprintln(cmd.OutOrStdout(), style.Out.Status("Published", fmt.Sprintf("%s %s (%d bytes)", cfg.Project.Name, cfg.Project.Version, len(archive))))
			return nil
		},
	}
}
