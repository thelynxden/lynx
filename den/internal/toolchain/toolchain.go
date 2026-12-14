// Package toolchain finds `lynxc` and checks that it matches Den (docs/TASKS.md T17.5).
package toolchain

import (
	"bytes"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
)

// Compiler is a `lynxc` executable and its version.
type Compiler struct {
	Path    string
	Version string
}

func executable(name string) string {
	if runtime.GOOS == "windows" {
		return name + ".exe"
	}
	return name
}

// Find looks for `lynxc` next to Den, as installers place it, then on PATH.
func Find(denPath string, lookPath func(string) (string, error)) (string, error) {
	if denPath != "" {
		next := filepath.Join(filepath.Dir(denPath), executable("lynxc"))
		if info, err := os.Stat(next); err == nil && !info.IsDir() {
			return next, nil
		}
	}
	if path, err := lookPath("lynxc"); err == nil {
		return path, nil
	}
	return "", errors.New("cannot find lynxc: it is not next to den or on PATH; install the Lynx toolchain")
}

// ParseVersion reads the output of `lynxc --version`: `lynxc 0.1.0`.
func ParseVersion(output string) (string, error) {
	fields := strings.Fields(output)
	if len(fields) != 2 || fields[0] != "lynxc" {
		return "", fmt.Errorf("unexpected output from `lynxc --version`: %q", strings.TrimSpace(output))
	}
	return fields[1], nil
}

// Compatible reports whether Den and lynxc can work together: the same major and minor
// version, since they are released together (T21.2).
func Compatible(den, lynxc string) bool {
	return majorMinor(den) == majorMinor(lynxc) && majorMinor(den) != ""
}

func majorMinor(version string) string {
	parts := strings.SplitN(version, ".", 3)
	if len(parts) < 2 {
		return ""
	}
	return parts[0] + "." + parts[1]
}

// Locate finds lynxc for this process and checks its version against Den's.
func Locate(denVersion string) (*Compiler, error) {
	denPath, _ := os.Executable()
	// lynxc is next to the real den, not next to a symbolic link to it (/usr/bin/den).
	if real, err := filepath.EvalSymlinks(denPath); err == nil {
		denPath = real
	}
	path, err := Find(denPath, exec.LookPath)
	if err != nil {
		return nil, err
	}
	var out bytes.Buffer
	cmd := exec.Command(path, "--version")
	cmd.Stdout = &out
	if err := cmd.Run(); err != nil {
		return nil, fmt.Errorf("cannot run %s: %w", path, err)
	}
	version, err := ParseVersion(out.String())
	if err != nil {
		return nil, err
	}
	if !Compatible(denVersion, version) {
		return nil, fmt.Errorf("%s is version %s, but this Den is %s; install matching versions of the Lynx toolchain", path, version, denVersion)
	}
	return &Compiler{Path: path, Version: version}, nil
}
