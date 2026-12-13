package style

import (
	"os"
	"testing"
)

func TestDecide(t *testing.T) {
	// Test output is redirected, so `auto` sees no terminal.
	tests := []struct {
		when string
		env  map[string]string
		want bool
	}{
		{"always", nil, true},
		{"always", map[string]string{"NO_COLOR": "1"}, true},
		{"never", map[string]string{"CLICOLOR_FORCE": "1"}, false},
		{"auto", nil, false},
		{"auto", map[string]string{"CLICOLOR_FORCE": "1"}, true},
		{"auto", map[string]string{"CLICOLOR_FORCE": "0"}, false},
		{"auto", map[string]string{"CLICOLOR_FORCE": "1", "NO_COLOR": "1"}, false},
	}
	for _, test := range tests {
		getenv := func(name string) string { return test.env[name] }
		if got := decide(test.when, os.Stdout, getenv); got != test.want {
			t.Errorf("--color %s with %v: got %v, want %v", test.when, test.env, got, test.want)
		}
	}
	if err := Configure("sometimes"); err == nil {
		t.Error("an invalid --color value must be an error")
	}
}

func TestPaint(t *testing.T) {
	off, on := &Styler{}, &Styler{on: true}
	if got := off.Status("Compiling", "hello"); got != "Compiling hello" {
		t.Errorf("plain: %q", got)
	}
	if got := on.Status("Compiling", "hello"); got != "\x1b[1;32mCompiling\x1b[0m hello" {
		t.Errorf("colored: %q", got)
	}
	if got := on.Error("bad"); got != "\x1b[1;31merror\x1b[0m\x1b[1m: bad\x1b[0m" {
		t.Errorf("error: %q", got)
	}
}
