package lynxup

import (
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"

	"github.com/thelynxden/lynx/den/internal/toolchain"
)

// Kind is how a toolchain was installed.
type Kind string

const (
	Setup    Kind = "the Windows installer"
	Pkg      Kind = "the macOS installer"
	Deb      Kind = "a .deb package"
	RPM      Kind = "a .rpm package"
	Arch     Kind = "an Arch package"
	Script   Kind = "install.sh"
	Archive  Kind = "an archive"
	Homebrew Kind = "Homebrew"
	Scoop    Kind = "Scoop"
)

// manager is the command that updates what a package manager installed from its own
// listing. Replacing its files would leave it with a wrong idea of what is there.
func (k Kind) manager() string {
	switch k {
	case Homebrew:
		return "brew upgrade lynx"
	case Scoop:
		return "scoop update lynx"
	}
	return ""
}

// Installation is an installed toolchain.
type Installation struct {
	// Root has bin, lib, and share (Architecture §10).
	Root string
	Kind Kind
	// run runs a program that installs something; tests replace it.
	run func(name string, args ...string) error
}

// FindInstallation is the toolchain that this lynxup is part of.
func FindInstallation() (*Installation, error) {
	exe, err := os.Executable()
	if err != nil {
		return nil, err
	}
	// Through links, such as /usr/bin/lynxup.
	if exe, err = filepath.EvalSymlinks(exe); err != nil {
		return nil, err
	}
	root := filepath.Dir(filepath.Dir(exe))
	if _, err := os.Stat(lynxc(root)); err != nil {
		return nil, fmt.Errorf("lynxup updates the Lynx it is part of, and there is no lynxc next to %s; install Lynx from https://lynxlang.dev/download", exe)
	}
	return &Installation{Root: root, Kind: kindOf(root, runtime.GOOS, owner), run: run}, nil
}

func program(root, name string) string {
	if runtime.GOOS == "windows" {
		name += ".exe"
	}
	return filepath.Join(root, "bin", name)
}

func lynxc(root string) string { return program(root, "lynxc") }

// hasLynxup tells whether the installed version has lynxup; the first ones did not.
func (i *Installation) hasLynxup() bool {
	_, err := os.Stat(program(i.Root, "lynxup"))
	return err == nil
}

// kindOf tells how the toolchain in `root` was installed. `owner` asks Linux's package
// managers who installed a file.
func kindOf(root, goos string, owner func(file string) Kind) Kind {
	slashed := filepath.ToSlash(root)
	has := func(file string) bool {
		_, err := os.Stat(filepath.Join(root, file))
		return err == nil
	}
	if goos != "windows" && strings.Contains(slashed, "/Cellar/") {
		return Homebrew
	}
	switch goos {
	case "windows":
		if strings.Contains(strings.ToLower(slashed), "/scoop/apps/") {
			return Scoop
		}
		if has("uninstall.exe") {
			return Setup
		}
	case "darwin":
		if has("uninstall.sh") {
			return Pkg
		}
	case "linux":
		if kind := owner(filepath.Join(root, "bin", "lynxc")); kind != "" {
			return kind
		}
	}
	// install.sh puts itself into <prefix>/lib/lynx; an unpacked archive has it too, but in
	// a directory of its own.
	if has("install.sh") && strings.HasSuffix(slashed, "/lib/lynx") {
		return Script
	}
	return Archive
}

func owner(file string) Kind {
	for _, manager := range []struct {
		kind Kind
		args []string
	}{
		{Deb, []string{"dpkg-query", "-S", file}},
		{RPM, []string{"rpm", "-qf", file}},
		{Arch, []string{"pacman", "-Qo", file}},
	} {
		if exec.Command(manager.args[0], manager.args[1:]...).Run() == nil {
			return manager.kind
		}
	}
	return ""
}

// Version asks the installed compiler.
func (i *Installation) Version() (string, error) {
	output, err := exec.Command(lynxc(i.Root), "--version").Output()
	if err != nil {
		return "", fmt.Errorf("cannot run the installed lynxc: %w", err)
	}
	return toolchain.ParseVersion(string(output))
}

// asset is the release file that installs `version` the way this toolchain was.
func (i *Installation) asset(version, goos, goarch string) (string, error) {
	type names struct{ target, windows, macos, deb, rpm string }
	known := map[string]names{
		"windows/amd64": {target: "x86_64-pc-windows-msvc.zip", windows: "x64"},
		"windows/arm64": {target: "aarch64-pc-windows-msvc.zip", windows: "arm64"},
		"darwin/amd64":  {target: "x86_64-apple-darwin.tar.gz", macos: "x86_64"},
		"darwin/arm64":  {target: "aarch64-apple-darwin.tar.gz", macos: "arm64"},
		"linux/amd64":   {target: "x86_64-unknown-linux-gnu.tar.gz", deb: "amd64", rpm: "x86_64"},
		"linux/arm64":   {target: "aarch64-unknown-linux-gnu.tar.gz", deb: "arm64", rpm: "aarch64"},
	}
	n, ok := known[goos+"/"+goarch]
	if !ok {
		return "", fmt.Errorf("there are no Lynx releases for %s on %s", goos, goarch)
	}
	switch i.Kind {
	case Setup:
		return fmt.Sprintf("lynx-%s-windows-%s-setup.exe", version, n.windows), nil
	case Pkg:
		return fmt.Sprintf("lynx-%s-macos-%s.pkg", version, n.macos), nil
	case Deb:
		return fmt.Sprintf("lynx_%s_%s.deb", version, n.deb), nil
	case RPM:
		return fmt.Sprintf("lynx-%s-1.%s.rpm", version, n.rpm), nil
	case Arch:
		return fmt.Sprintf("lynx-%s-1-%s.pkg.tar.zst", version, n.rpm), nil
	}
	return fmt.Sprintf("lynx-%s-%s", version, n.target), nil
}

// install installs a release file, which was checked. `dir` is for temporary files.
func (i *Installation) install(file, version, dir string) error {
	switch i.Kind {
	case Setup:
		return i.runSetup(file)
	case Pkg:
		return i.asRoot("installer", "-pkg", file, "-target", "/")
	case Deb:
		// apt's own user cannot read the file in this user's directory, and says so.
		return i.asRoot("dpkg", "-i", file)
	case RPM:
		// Also installs an older version. Newer versions of rpm refuse packages without a
		// signature, which these do not have yet; the file's hash was checked instead.
		return i.asRoot("rpm", "-U", "--oldpackage", "--replacepkgs", "--nosignature", file)
	case Arch:
		return i.asRoot("pacman", "-U", "--noconfirm", file)
	}
	unpacked := filepath.Join(dir, "unpacked")
	if err := unpack(file, unpacked); err != nil {
		return err
	}
	entries, err := os.ReadDir(unpacked)
	if err != nil {
		return err
	}
	if len(entries) != 1 || !entries[0].IsDir() {
		return errors.New("the archive does not have one directory")
	}
	source := filepath.Join(unpacked, entries[0].Name())
	if _, err := os.Stat(lynxc(source)); err != nil {
		return errors.New("the archive has no lynxc")
	}
	if i.Kind == Script {
		// <prefix>/lib/lynx
		prefix := filepath.Dir(filepath.Dir(i.Root))
		script := filepath.Join(source, "install.sh")
		if writable(i.Root) {
			return i.run("sh", script, "--prefix", prefix)
		}
		return i.asRoot("sh", script, "--prefix", prefix)
	}
	if !writable(i.Root) {
		return fmt.Errorf("%s cannot be written; run lynxup as the user who unpacked Lynx there", i.Root)
	}
	return replace(i.Root, source)
}

// asRoot runs a command as root, with sudo unless this is root. It shows the command first,
// because sudo asks for a password for it.
func (i *Installation) asRoot(name string, args ...string) error {
	if os.Geteuid() != 0 {
		args = append([]string{name}, args...)
		name = "sudo"
	}
	fmt.Println("  " + name + " " + strings.Join(args, " "))
	return i.run(name, args...)
}

func run(name string, args ...string) error {
	command := exec.Command(name, args...)
	command.Stdin, command.Stdout, command.Stderr = os.Stdin, os.Stdout, os.Stderr
	if err := command.Run(); err != nil {
		return fmt.Errorf("%s: %w", name, err)
	}
	return nil
}

// writable tells whether files in `root`/bin can be replaced.
func writable(root string) bool {
	file, err := os.CreateTemp(filepath.Join(root, "bin"), ".lynxup-*")
	if err != nil {
		return false
	}
	file.Close()
	return os.Remove(file.Name()) == nil
}
