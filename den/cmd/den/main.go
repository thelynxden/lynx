// Command den is the Lynx package manager and build orchestrator.
package main

import (
	"os"

	"github.com/thelynxden/lynx/den/internal/cli"
)

// version is replaced at release time with -ldflags "-X main.version=..." (task T21.2).
var version = "0.1.0"

func main() {
	if err := cli.NewRootCommand(version).Execute(); err != nil {
		os.Exit(1)
	}
}
