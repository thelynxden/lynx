// Package settings has Den's settings of this user, which `den config` shows and changes.
// They are in config.lynxb in Den's directory (~/.lynx, or LYNX_HOME). A project's own
// settings are in its project.lynxb.
package settings

import (
	"errors"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/thelynxden/lynx/den/internal/config"
	"github.com/thelynxden/lynx/den/internal/storage"
)

// Setting is one that Den has.
type Setting struct {
	Name    string
	About   string
	Default string
	// Choices are the values it can have; without them, it is text that `check` accepts.
	Choices []string
	check   func(value string) error
	// Environment is a variable that comes before the setting, or "".
	Environment string
}

// All are Den's settings.
var All = []Setting{
	{
		Name: "color", About: "When to color output; --color comes first",
		Default: "auto", Choices: []string{"auto", "always", "never"},
	},
	{
		Name: "registry", About: "Where packages come from and are published to",
		Default: "https://den.lynxlang.dev/registry", check: checkRegistry, Environment: "LYNX_REGISTRY",
	},
}

func checkRegistry(value string) error {
	address, err := url.Parse(value)
	if err == nil && (address.Scheme == "https" || address.Scheme == "http") && address.Host != "" && address.User == nil {
		return nil
	}
	if strings.HasPrefix(value, "file://") && len(value) > len("file://") {
		return nil
	}
	return errors.New("it must be an address such as https://packages.example.org/lynx, without a password, or a directory such as file:///srv/lynx")
}

// Find is the setting called `name`.
func Find(name string) (Setting, error) {
	var names []string
	for _, setting := range All {
		if setting.Name == name {
			return setting, nil
		}
		names = append(names, setting.Name)
	}
	hint := config.DidYouMean(name, names)
	if hint == "" {
		hint = "; there are " + strings.ReplaceAll(config.OrList(names), " or ", " and ")
	}
	return Setting{}, fmt.Errorf("Den has no setting `%s`%s", name, hint)
}

// Check says what is wrong with a value, or nil.
func (s Setting) Check(value string) error {
	if s.Choices != nil {
		if slices.Contains(s.Choices, value) {
			return nil
		}
		return fmt.Errorf("`%s` must be %s, not `%s`%s", s.Name, config.OrList(s.Choices), value, config.DidYouMean(value, s.Choices))
	}
	if err := s.check(value); err != nil {
		return fmt.Errorf("`%s` cannot be %q: %w", s.Name, value, err)
	}
	return nil
}

// Path is the file with the settings.
func Path() (string, error) {
	home, err := storage.Default("", nil)
	if err != nil {
		return "", err
	}
	return filepath.Join(home.Root, "config.lynxb"), nil
}

func read() (path string, data []byte, err error) {
	if path, err = Path(); err != nil {
		return "", nil, err
	}
	data, err = os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		err = nil
	}
	return path, data, err
}

// Get is a setting's value, and where it is from: "the default", "config.lynxb", or the
// environment variable's name.
func (s Setting) Get() (value, from string, err error) {
	if s.Environment != "" {
		if value := os.Getenv(s.Environment); value != "" {
			return value, s.Environment, nil
		}
	}
	path, data, err := read()
	if err != nil {
		return "", "", err
	}
	all, err := config.ReadKeyValues(path, data)
	if err != nil {
		return "", "", err
	}
	value, from = s.Default, "the default"
	for _, found := range all {
		if found.Name != s.Name {
			// A newer Den can have more settings than this one.
			continue
		}
		if err := s.Check(found.Value); err != nil {
			return "", "", &config.Error{File: path, Line: found.Line, Column: found.Column, Message: err.Error()}
		}
		value, from = found.Value, "config.lynxb"
	}
	return value, from, nil
}

// Value is the value of the setting `name`, which has to exist.
func Value(name string) (string, error) {
	s, err := Find(name)
	if err != nil {
		return "", err
	}
	value, _, err := s.Get()
	return value, err
}

// Set changes the setting for all projects of this user.
func (s Setting) Set(value string) error {
	if err := s.Check(value); err != nil {
		return err
	}
	return change(func(path string, data []byte) ([]byte, error) {
		return config.SetKeyValue(path, data, s.Name, value, s.Choices != nil)
	})
}

// Unset goes back to the default.
func (s Setting) Unset() error {
	return change(func(path string, data []byte) ([]byte, error) {
		return config.UnsetKeyValue(path, data, s.Name)
	})
}

func change(edit func(path string, data []byte) ([]byte, error)) error {
	path, data, err := read()
	if err != nil {
		return err
	}
	after, err := edit(path, data)
	if err != nil || string(after) == string(data) {
		return err
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	return os.WriteFile(path, after, 0o644)
}
