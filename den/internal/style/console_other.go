//go:build !windows

package style

import "os"

// enableColors needs nothing outside Windows: terminals understand ANSI escapes.
func enableColors(*os.File) bool { return true }
