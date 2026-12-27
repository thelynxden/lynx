// Command lynxup updates the Lynx toolchain it is part of.
package main

import (
	"os"

	"github.com/thelynxden/lynx/den/internal/lynxup"
)

// version is replaced at release time with -ldflags "-X main.version=..." (task T21.2).
var version = "0.1.1"

func main() {
	os.Exit(lynxup.Execute(version))
}
