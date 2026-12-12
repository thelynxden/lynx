package cli

import (
	"bytes"
	"strings"
	"testing"
)

func run(t *testing.T, args ...string) (string, error) {
	t.Helper()
	cmd := NewRootCommand("1.2.3")
	var out bytes.Buffer
	cmd.SetOut(&out)
	cmd.SetErr(&out)
	cmd.SetArgs(args)
	err := cmd.Execute()
	return out.String(), err
}

func TestVersionFlagPrintsVersion(t *testing.T) {
	out, err := run(t, "--version")
	if err != nil {
		t.Fatalf("--version failed: %v", err)
	}
	if got, want := strings.TrimSpace(out), "den version 1.2.3"; got != want {
		t.Errorf("--version printed %q, want %q", got, want)
	}
}

func TestNoArgumentsShowsHelp(t *testing.T) {
	out, err := run(t)
	if err != nil {
		t.Fatalf("den with no arguments failed: %v", err)
	}
	if !strings.Contains(out, "Den is the Lynx package manager") {
		t.Errorf("help text missing description:\n%s", out)
	}
}

func TestUnknownFlagIsAnError(t *testing.T) {
	if _, err := run(t, "--no-such-flag"); err == nil {
		t.Error("expected an error for an unknown flag")
	}
}
