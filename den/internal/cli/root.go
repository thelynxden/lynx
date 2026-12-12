// Package cli defines Den's command-line interface.
package cli

import "github.com/spf13/cobra"

// NewRootCommand returns the `den` command. Subcommands are added by their tasks
// in docs/TASKS.md (Phase 17).
func NewRootCommand(version string) *cobra.Command {
	return &cobra.Command{
		Use:           "den",
		Short:         "Den is the Lynx package manager and build orchestrator",
		Version:       version,
		SilenceUsage:  true,
		SilenceErrors: false,
	}
}
