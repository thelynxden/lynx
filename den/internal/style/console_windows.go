package style

import (
	"os"

	"golang.org/x/sys/windows"
)

// enableColors turns on ANSI escape handling in a Windows console. Redirected output has
// no console, which is fine: the escapes are for whatever reads it (CLICOLOR_FORCE).
func enableColors(f *os.File) bool {
	handle := windows.Handle(f.Fd())
	var mode uint32
	if err := windows.GetConsoleMode(handle, &mode); err != nil {
		return true
	}
	if mode&windows.ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0 {
		return true
	}
	return windows.SetConsoleMode(handle, mode|windows.ENABLE_VIRTUAL_TERMINAL_PROCESSING) == nil
}
