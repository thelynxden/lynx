// Package style colors Den's messages on terminals.
//
// Colors are on for a stream when `--color always` is given, or with `--color auto` (the
// default) when the stream is a terminal, NO_COLOR is unset, and TERM is not "dumb".
// CLICOLOR_FORCE turns them on in auto mode even when output is redirected.
package style

import (
	"fmt"
	"os"

	"golang.org/x/term"
)

// Styler colors text for one output stream.
type Styler struct {
	on bool
}

// Out styles standard output, and Err standard error. Both start off, so tests and
// library callers get plain text unless Configure turns them on.
var (
	Out = &Styler{}
	Err = &Styler{}
)

// Configure decides colors for standard output and standard error from `--color`.
func Configure(when string) error {
	switch when {
	case "always", "never", "auto":
	default:
		return fmt.Errorf("invalid --color %q: use auto, always, or never", when)
	}
	Out.on = decide(when, os.Stdout, os.Getenv)
	Err.on = decide(when, os.Stderr, os.Getenv)
	return nil
}

func decide(when string, f *os.File, getenv func(string) string) bool {
	switch when {
	case "always":
		enableColors(f)
		return true
	case "never":
		return false
	}
	if getenv("NO_COLOR") != "" {
		return false
	}
	if force := getenv("CLICOLOR_FORCE"); force != "" && force != "0" {
		enableColors(f)
		return true
	}
	if getenv("TERM") == "dumb" || !term.IsTerminal(int(f.Fd())) {
		return false
	}
	return enableColors(f)
}

// On reports whether this stream is colored.
func (s *Styler) On() bool { return s.on }

// Flag is the `--color` value that gives another program the same choice.
func (s *Styler) Flag() string {
	if s.on {
		return "always"
	}
	return "never"
}

func (s *Styler) paint(code, text string) string {
	if !s.on || text == "" {
		return text
	}
	return "\x1b[" + code + "m" + text + "\x1b[0m"
}

func (s *Styler) Bold(text string) string   { return s.paint("1", text) }
func (s *Styler) Red(text string) string    { return s.paint("1;31", text) }
func (s *Styler) Green(text string) string  { return s.paint("1;32", text) }
func (s *Styler) Yellow(text string) string { return s.paint("1;33", text) }
func (s *Styler) Blue(text string) string   { return s.paint("1;34", text) }
func (s *Styler) Cyan(text string) string   { return s.paint("1;36", text) }
func (s *Styler) Dim(text string) string    { return s.paint("2", text) }

// Status is a progress line such as "Compiling hello 0.1.0", with the verb in green.
func (s *Styler) Status(verb, rest string) string {
	if rest == "" {
		return s.Green(verb)
	}
	return s.Green(verb) + " " + rest
}

// Severity colors a diagnostic severity word: error red, warning yellow, others cyan.
func (s *Styler) Severity(severity, text string) string {
	switch severity {
	case "error":
		return s.Red(text)
	case "warning":
		return s.Yellow(text)
	}
	return s.Cyan(text)
}

// Error is "error: message" with the label in red.
func (s *Styler) Error(message string) string {
	return s.Red("error") + s.Bold(": "+message)
}
