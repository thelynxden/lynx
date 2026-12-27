//go:build !windows

package lynxup

import "errors"

// elevate does nothing here: sudo runs only the commands that need it.
func (i *Installation) elevate(string, bool) (bool, error) { return false, nil }

func (i *Installation) runSetup(string) error {
	return errors.New("the setup program is for Windows")
}
