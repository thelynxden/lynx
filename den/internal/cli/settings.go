package cli

import (
	"errors"
	"fmt"

	"github.com/spf13/cobra"

	"github.com/thelynxden/lynx/den/internal/settings"
	"github.com/thelynxden/lynx/den/internal/style"
)

func configCommand() *cobra.Command {
	var unset bool
	cmd := &cobra.Command{
		Use:   "config [name] [value]",
		Short: "Show or change Den's settings on this computer",
		Long: "Show or change Den's settings on this computer: all of them, or the one called <name>. " +
			"With a value, the setting changes for all your projects. A project's own settings are in its project.lynxb.",
		Args: cobra.MaximumNArgs(2),
		RunE: func(cmd *cobra.Command, args []string) error {
			out := cmd.OutOrStdout()
			if len(args) == 0 {
				if unset {
					return errors.New("--unset needs the name of a setting")
				}
				return listSettings(cmd)
			}
			setting, err := settings.Find(args[0])
			if err != nil {
				return err
			}
			switch {
			case unset && len(args) == 2:
				return errors.New("--unset goes back to the default, so it takes no value")
			case unset:
				if err := setting.Unset(); err != nil {
					return err
				}
			case len(args) == 2:
				if err := setting.Set(args[1]); err != nil {
					return err
				}
			default:
				value, _, err := setting.Get()
				if err != nil {
					return err
				}
				fmt.Fprintln(out, value)
				return nil
			}
			value, from, err := setting.Get()
			if err != nil {
				return err
			}
			if from == setting.Environment && from != "" {
				fmt.Fprintf(cmd.ErrOrStderr(), "%s the environment variable %s is set and comes first: %s\n", style.Err.Yellow("note:"), from, value)
				return nil
			}
			fmt.Fprintln(out, style.Out.Status("Set", setting.Name+" to "+value))
			return nil
		},
	}
	cmd.Flags().BoolVar(&unset, "unset", false, "go back to the default")
	return cmd
}

func listSettings(cmd *cobra.Command) error {
	out := cmd.OutOrStdout()
	path, err := settings.Path()
	if err != nil {
		return err
	}
	for _, setting := range settings.All {
		value, from, err := setting.Get()
		if err != nil {
			return err
		}
		fmt.Fprintf(out, "%s = %s  (%s)\n    %s\n", style.Out.Bold(setting.Name), value, from, setting.About)
	}
	fmt.Fprintf(out, "\nIn %s\n", path)
	return nil
}
