package lynxup

import (
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"

	"golang.org/x/sys/windows/registry"
)

// forEveryone tells whether the toolchain is installed for all users, which takes an
// administrator to change.
func forEveryone(root string) bool {
	// Where the installer notes its directory (installers/windows/lynx.nsi).
	key, err := registry.OpenKey(registry.LOCAL_MACHINE, `Software\Lynx`, registry.QUERY_VALUE|registry.WOW64_64KEY)
	if err != nil {
		return false
	}
	defer key.Close()
	dir, _, err := key.GetStringValue("InstallDir")
	return err == nil && strings.EqualFold(filepath.Clean(dir), filepath.Clean(root))
}

// elevate runs this update as an administrator, after Windows asked the user, when it takes
// one. It returns whether it did.
func (i *Installation) elevate(version string, force bool) (bool, error) {
	if i.Kind != Setup || writable(i.Root) {
		return false, nil
	}
	exe, err := os.Executable()
	if err != nil {
		return false, err
	}
	// `version` has only characters of a version.
	arguments := "'update','" + version + "'"
	if force {
		arguments += ",'--force'"
	}
	script := fmt.Sprintf(
		"$p = Start-Process -FilePath '%s' -ArgumentList %s -Verb RunAs -Wait -PassThru; exit $p.ExitCode",
		strings.ReplaceAll(exe, "'", "''"), arguments)
	fmt.Println("Lynx is installed for all users, so Windows asks for permission.")
	command := exec.Command("powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script)
	command.Stdout, command.Stderr = os.Stdout, os.Stderr
	if err := command.Run(); err != nil {
		return true, errors.New("the update did not get permission, or failed; you can also run lynxup in a terminal that was opened as administrator")
	}
	return true, nil
}

// setupCommand is an NSIS installer's silent installation to `root`.
func setupCommand(file, mode, root string) *exec.Cmd {
	command := exec.Command(file)
	// NSIS wants /D last and never in quotes, which exec would add for a space.
	command.SysProcAttr = &syscall.SysProcAttr{
		CmdLine: fmt.Sprintf(`"%s" /S %s /D=%s`, file, mode, root),
	}
	if mode == "/CurrentUser" {
		// The setup asks for the most rights the user can have; it needs none for this.
		command.Env = append(os.Environ(), "__COMPAT_LAYER=RunAsInvoker")
	}
	return command
}

// runSetup runs the installer without its windows, in the same place and for the same users.
func (i *Installation) runSetup(file string) error {
	restore, err := aside(i.Root)
	if err != nil {
		restore()
		return err
	}
	mode := "/CurrentUser"
	if forEveryone(i.Root) {
		mode = "/AllUsers"
	}
	err = setupCommand(file, mode, i.Root).Run()
	if err == nil {
		// Silently, it can fail without saying so.
		_, err = i.Version()
	}
	if err != nil {
		restore()
		return fmt.Errorf("the setup program failed, and the old version is back: %w", err)
	}
	i.cleanUp()
	return nil
}
