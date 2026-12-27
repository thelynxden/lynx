// Package lynxup updates the Lynx toolchain (Architecture §10): it finds out how the
// toolchain it is part of was installed, and installs another version the same way.
package lynxup

import (
	"fmt"
	"io"
	"os"
	"runtime"

	"github.com/spf13/cobra"
	"github.com/thelynxden/lynx/den/internal/style"
	"golang.org/x/mod/semver"
)

// Execute runs lynxup with the process's arguments, and returns its exit code.
func Execute(version string) int {
	style.Configure("auto")
	if err := NewCommand(version, newUpdater).Execute(); err != nil {
		fmt.Fprintln(os.Stderr, style.Err.Error(err.Error()))
		return 1
	}
	return 0
}

// updater is what the commands work with; tests replace parts of it.
type updater struct {
	installation *Installation
	releases     *Releases
	out          io.Writer
}

func newUpdater(out io.Writer) (*updater, error) {
	installation, err := FindInstallation()
	if err != nil {
		return nil, err
	}
	releases, err := ReleasesFromEnvironment()
	if err != nil {
		return nil, err
	}
	return &updater{installation: installation, releases: releases, out: out}, nil
}

// NewCommand returns the `lynxup` command.
func NewCommand(version string, start func(io.Writer) (*updater, error)) *cobra.Command {
	root := &cobra.Command{
		Use:           "lynxup",
		Short:         "lynxup updates Lynx: the compiler, Den, the language server, and itself",
		Version:       version,
		SilenceUsage:  true,
		SilenceErrors: true,
	}
	color := root.PersistentFlags().String("color", "auto", "when to color output: auto, always, or never")
	root.PersistentPreRunE = func(*cobra.Command, []string) error { return style.Configure(*color) }

	var force bool
	update := &cobra.Command{
		Use:   "update [version]",
		Short: "Update Lynx to the newest version, or to the one given",
		Long: "Update Lynx to the newest version, or to the one given, which can also be an older one.\n" +
			"Lynx stays where it is installed, and is installed the same way.",
		Args: cobra.MaximumNArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			u, err := start(cmd.OutOrStdout())
			if err != nil {
				return err
			}
			wanted := ""
			if len(args) == 1 {
				wanted = args[0]
			}
			return u.update(wanted, force)
		},
	}
	update.Flags().BoolVar(&force, "force", false, "install it again when this version is already installed")
	root.AddCommand(update,
		&cobra.Command{
			Use:   "check",
			Short: "Say whether there is a newer version, and change nothing",
			Args:  cobra.NoArgs,
			RunE: func(cmd *cobra.Command, args []string) error {
				u, err := start(cmd.OutOrStdout())
				if err != nil {
					return err
				}
				return u.check()
			},
		},
		&cobra.Command{
			Use:   "show",
			Short: "Show which version is installed, where, and how",
			Args:  cobra.NoArgs,
			RunE: func(cmd *cobra.Command, args []string) error {
				u, err := start(cmd.OutOrStdout())
				if err != nil {
					return err
				}
				version, err := u.installation.Version()
				if err != nil {
					return err
				}
				fmt.Fprintf(u.out, "Lynx %s\nin %s\ninstalled with %s\n", version, u.installation.Root, u.installation.Kind)
				return nil
			},
		},
	)
	return root
}

func (u *updater) check() error {
	installed, err := u.installation.Version()
	if err != nil {
		return err
	}
	newest, err := u.releases.Latest()
	if err != nil {
		return err
	}
	if semver.Compare("v"+newest, "v"+installed) > 0 {
		fmt.Fprintln(u.out, style.Out.Status("Available", fmt.Sprintf("Lynx %s (installed: %s); run `lynxup update`", newest, installed)))
		return nil
	}
	fmt.Fprintf(u.out, "Lynx %s is %s\n", installed, style.Out.Green("up to date"))
	return nil
}

func (u *updater) update(wanted string, force bool) error {
	target, err := parseWanted(wanted)
	if err != nil {
		return err
	}
	// Left by an update of a file that was running (Windows).
	u.installation.cleanUp()
	installed, err := u.installation.Version()
	if err != nil {
		return err
	}
	if target == "" {
		if target, err = u.releases.Latest(); err != nil {
			return err
		}
		// Somebody who tries a version that is not out yet keeps it.
		if semver.Compare("v"+target, "v"+installed) < 0 {
			target = installed
		}
	}
	if target == installed && !force {
		fmt.Fprintf(u.out, "Lynx %s is %s\n", installed, style.Out.Green("up to date"))
		return nil
	}
	if instead := u.installation.Kind.manager(); instead != "" {
		return fmt.Errorf("this Lynx was installed with %s, which has to update it: run `%s`", u.installation.Kind, instead)
	}
	name, err := u.installation.asset(target, runtime.GOOS, runtime.GOARCH)
	if err != nil {
		return err
	}
	if done, err := u.installation.elevate(target, force); done || err != nil {
		if err != nil {
			return err
		}
		return u.verify(installed, target)
	}
	dir, err := os.MkdirTemp("", "lynxup-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(dir)
	fmt.Fprintln(u.out, style.Out.Status("Downloading", "Lynx "+target))
	file, err := u.releases.Download(target, name, dir)
	if err != nil {
		return err
	}
	fmt.Fprintln(u.out, style.Out.Status("Installing", "to "+u.installation.Root))
	if err := u.installation.install(file, target, dir); err != nil {
		return fmt.Errorf("Lynx %s was not installed: %w", target, err)
	}
	return u.verify(installed, target)
}

// verify makes sure that the new version really is there and runs.
func (u *updater) verify(before, target string) error {
	now, err := u.installation.Version()
	if err != nil {
		return fmt.Errorf("the update did not work: %w; install Lynx again from https://lynxlang.dev/download", err)
	}
	if now != target {
		return fmt.Errorf("the update did not work: Lynx is still %s", now)
	}
	text := fmt.Sprintf("Lynx %s (was %s)", target, before)
	if before == target {
		text = fmt.Sprintf("Lynx %s again", target)
	}
	fmt.Fprintln(u.out, style.Out.Status("Installed", text))
	fmt.Fprintln(u.out, "Restart your editor, so that it uses the new language server.")
	if !u.installation.hasLynxup() {
		fmt.Fprintf(u.out, "%s: Lynx %s does not have lynxup yet; to update again, use https://lynxlang.dev/download\n",
			style.Out.Yellow("warning"), target)
	}
	return nil
}
