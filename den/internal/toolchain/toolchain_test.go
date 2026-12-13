package toolchain

import (
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"testing"
)

// The test binary also plays a fake lynxc: with FAKE_LYNXC_VERSION set, it prints that
// version like `lynxc --version` does.
func TestMain(m *testing.M) {
	if version := os.Getenv("FAKE_LYNXC_VERSION"); version != "" {
		fmt.Printf("lynxc %s\n", version)
		os.Exit(0)
	}
	os.Exit(m.Run())
}

// fakeLynxc copies the test binary to `dir` as lynxc.
func fakeLynxc(t *testing.T, dir string) string {
	t.Helper()
	self, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(self)
	if err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(dir, executable("lynxc"))
	if err := os.WriteFile(path, data, 0o755); err != nil {
		t.Fatal(err)
	}
	return path
}

func TestFindPrefersTheCompilerNextToDen(t *testing.T) {
	dir := t.TempDir()
	next := fakeLynxc(t, dir)
	onPath := func(string) (string, error) { return "/elsewhere/lynxc", nil }
	got, err := Find(filepath.Join(dir, executable("den")), onPath)
	if err != nil || got != next {
		t.Errorf("got %q, %v; want %q", got, err, next)
	}
	got, err = Find(filepath.Join(t.TempDir(), executable("den")), onPath)
	if err != nil || got != "/elsewhere/lynxc" {
		t.Errorf("without one next to den: got %q, %v", got, err)
	}
	notFound := func(string) (string, error) { return "", errors.New("not found") }
	if _, err := Find(filepath.Join(t.TempDir(), "den"), notFound); err == nil {
		t.Error("expected an error when lynxc is nowhere")
	}
}

func TestVersions(t *testing.T) {
	if v, err := ParseVersion("lynxc 0.1.0\n"); err != nil || v != "0.1.0" {
		t.Errorf("got %q, %v", v, err)
	}
	if _, err := ParseVersion("something else"); err == nil {
		t.Error("expected an error for unexpected output")
	}
	for _, c := range []struct {
		den, lynxc string
		ok         bool
	}{
		{"0.1.0", "0.1.0", true},
		{"0.1.0", "0.1.7", true},
		{"0.1.0", "0.2.0", false},
		{"1.4.0", "2.4.0", false},
		{"0.1.0", "garbage", false},
	} {
		if got := Compatible(c.den, c.lynxc); got != c.ok {
			t.Errorf("Compatible(%s, %s) = %v", c.den, c.lynxc, got)
		}
	}
}

func TestAFakeLynxcReportsItsVersion(t *testing.T) {
	path := fakeLynxc(t, t.TempDir())
	cmd := exec.Command(path, "--version")
	cmd.Env = append(os.Environ(), "FAKE_LYNXC_VERSION=0.9.3")
	out, err := cmd.Output()
	if err != nil {
		t.Fatal(err)
	}
	if v, err := ParseVersion(string(out)); err != nil || v != "0.9.3" {
		t.Errorf("got %q, %v", v, err)
	}
	_ = runtime.GOOS
}
