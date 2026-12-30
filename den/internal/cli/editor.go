package cli

import (
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"slices"

	"github.com/spf13/cobra"

	"github.com/thelynxden/lynx/den/internal/build"
	"github.com/thelynxden/lynx/den/internal/config"
	"github.com/thelynxden/lynx/den/internal/registry"
	"github.com/thelynxden/lynx/den/internal/toolchain"
)

func fmtCommand(version string) *cobra.Command {
	var check bool
	cmd := &cobra.Command{
		Use:   "fmt",
		Short: "Format project.lynxb and the project's source code",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			s, err := open(cmd)
			if err != nil {
				return err
			}
			compiler, err := toolchain.Locate(version)
			if err != nil {
				return err
			}
			unformatted := false
			if s.project.File != nil {
				path := filepath.Join(s.project.Dir, config.LynxbName)
				data, err := os.ReadFile(path)
				if err != nil {
					return err
				}
				formatted, err := config.FormatLynxb(path, data)
				if err != nil {
					return err
				}
				if string(formatted) != string(data) {
					if check {
						unformatted = true
						fmt.Fprintln(cmd.ErrOrStderr(), config.LynxbName+" is not formatted")
					} else if err := os.WriteFile(path, formatted, 0o644); err != nil {
						return err
					}
				}
			}
			sources := []string{"fmt"}
			if check {
				sources = append(sources, "--check")
			}
			options := len(sources)
			for _, directory := range s.project.Config.Source.Directories {
				if path := s.project.Path(directory); fileExists(path) {
					sources = append(sources, path)
				}
			}
			if len(sources) > options {
				err := execute(cmd, compiler.Path, sources)
				var exit *ExitError
				if errors.As(err, &exit) && exit.Code == 1 && check {
					unformatted = true
				} else if err != nil {
					return err
				}
			}
			if unformatted {
				return &ExitError{Code: 1}
			}
			return nil
		},
	}
	cmd.Flags().BoolVar(&check, "check", false, "change nothing, and fail when something is not formatted")
	return cmd
}

// problem is an error or warning in a build file, for an editor.
type problem struct {
	Severity string `json:"severity"`
	Message  string `json:"message"`
	// File is where it is, which can be an included file.
	File   string `json:"file"`
	Line   int    `json:"line"`
	Column int    `json:"column"`
}

type editorTask struct {
	Name   string `json:"name"`
	Line   int    `json:"line"`
	Column int    `json:"column"`
}

// editorAnswer is what `den editor` prints (version 1).
type editorAnswer struct {
	Version     int                 `json:"version"`
	Problems    []problem           `json:"problems"`
	Tasks       []editorTask        `json:"tasks"`
	Suggestions []config.Suggestion `json:"suggestions,omitempty"`
	Formatted   *string             `json:"formatted,omitempty"`
}

// editorCommand answers an editor's questions about a build file whose text comes from
// standard input, saved or not.
func editorCommand(version string) *cobra.Command {
	var at int
	var format, code bool
	cmd := &cobra.Command{
		Use:    "editor <file>",
		Short:  "Check, complete, or format the text of a build file from standard input, for editors",
		Args:   cobra.ExactArgs(1),
		Hidden: true,
		RunE: func(cmd *cobra.Command, args []string) error {
			path, err := filepath.Abs(args[0])
			if err != nil {
				return err
			}
			text, err := io.ReadAll(io.LimitReader(cmd.InOrStdin(), 16<<20))
			if err != nil {
				return err
			}
			answer := editorAnswer{Version: 1, Problems: []problem{}, Tasks: []editorTask{}}
			switch {
			case cmd.Flags().Changed("complete"):
				answer.Suggestions = config.SuggestLynxb(string(text), at, publishedVersions)
			case format:
				formatted, err := config.FormatLynxb(path, text)
				if err != nil {
					answer.Problems = append(answer.Problems, asProblem(path, err))
					break
				}
				result := string(formatted)
				answer.Formatted = &result
			default:
				if err := checkBuildFile(&answer, version, path, text, code); err != nil {
					return err
				}
			}
			data, err := json.Marshal(answer)
			if err != nil {
				return err
			}
			_, err = fmt.Fprintln(cmd.OutOrStdout(), string(data))
			return err
		},
	}
	cmd.Flags().IntVar(&at, "complete", 0, "list what can be written at this offset, in bytes")
	cmd.Flags().BoolVar(&format, "format", false, "format the text")
	cmd.Flags().BoolVar(&code, "code", false, "check the code of the tasks too")
	return cmd
}

func asProblem(path string, err error) problem {
	p := problem{Severity: "error", Message: err.Error(), File: path, Line: 1, Column: 1}
	var at *config.Error
	if errors.As(err, &at) {
		p.Message, p.File, p.Line, p.Column = at.Message, at.File, max(1, at.Line), max(1, at.Column)
	}
	return p
}

func checkBuildFile(answer *editorAnswer, version, path string, text []byte, code bool) error {
	file, err := config.ParseBuildFile(path, text, config.HostOptions(""))
	if err != nil {
		answer.Problems = append(answer.Problems, asProblem(path, err))
		return nil
	}
	for _, task := range file.Tasks {
		answer.Tasks = append(answer.Tasks, editorTask{task.Name, task.Line, task.Column})
	}
	// Mistakes in a profile's values show only when it applies.
	for _, profile := range file.Profiles {
		if _, err := config.ParseBuildFile(path, text, config.HostOptions(profile)); err != nil {
			if p := asProblem(path, err); !slices.Contains(answer.Problems, p) {
				answer.Problems = append(answer.Problems, p)
			}
		}
	}
	if !code || !slices.ContainsFunc(file.Tasks, func(task config.FileTask) bool { return task.Run != nil }) {
		return nil
	}
	compiler, err := toolchain.Locate(version)
	if err != nil {
		return err
	}
	found, err := build.CheckTasks(compiler, path, file)
	if err != nil {
		return err
	}
	for _, d := range found {
		p := problem{Severity: d.Severity, Message: d.Message, File: path, Line: 1, Column: 1}
		for _, label := range d.Labels {
			if label.Primary {
				p.File, p.Line, p.Column = label.File, label.Line, label.Column
				if label.Message != "" {
					p.Message += ": " + label.Message
				}
				break
			}
		}
		for _, help := range d.Help {
			p.Message += "\n" + help
		}
		answer.Problems = append(answer.Problems, p)
	}
	return nil
}

// publishedVersions are a package's versions in the registry, newest first, or none when it
// cannot be reached.
func publishedVersions(name string) []string {
	client, err := registry.FromEnvironment()
	if err != nil {
		return nil
	}
	index, err := client.Index(name)
	if err != nil {
		return nil
	}
	var versions []string
	for _, release := range index.Versions {
		versions = append(versions, release.Version)
	}
	slices.Reverse(versions)
	return versions
}
