package cli

import (
	"errors"
	"fmt"
	"net/url"
	"os"
	"os/exec"
	"os/signal"
	"runtime"
	"strings"
	"unicode"

	"github.com/spf13/cobra"
	"github.com/thelynxden/lynx/den/internal/registry"
	"github.com/thelynxden/lynx/den/internal/style"
)

func loginCommand() *cobra.Command {
	return &cobra.Command{
		Use:   "login",
		Short: "Sign in to the registry through your browser, to publish packages",
		Long: "Sign in to the registry through your browser. Den remembers it on this computer, for\n" +
			"`den publish`. In CI, set LYNX_REGISTRY_TOKEN to a token from the registry instead.",
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			client, credentials, err := registryAndCredentials()
			if err != nil {
				return err
			}
			device, err := os.Hostname()
			if err != nil {
				device = "a computer"
			}
			client.Token = ""
			login, err := client.StartLogin(device)
			if err != nil {
				return err
			}
			out := cmd.OutOrStdout()
			fmt.Fprintf(out, "Approve this in your browser. The code there must be the same:\n\n    %s\n\n%s\n\n", style.Out.Bold(printable(login.Code)), printable(login.URL))
			openBrowser(login.URL)
			ctx, stop := signal.NotifyContext(cmd.Context(), os.Interrupt)
			defer stop()
			token, account, err := client.Wait(ctx, login)
			if ctx.Err() != nil {
				return errors.New("stopped; you are not signed in")
			}
			if err != nil {
				return err
			}
			if err := credentials.Set(client.Base, token); err != nil {
				return err
			}
			fmt.Fprintln(out, style.Out.Status("Signed in", "as "+describe(account)))
			if os.Getenv("LYNX_REGISTRY_TOKEN") != "" {
				fmt.Fprintln(cmd.ErrOrStderr(), "LYNX_REGISTRY_TOKEN is set, and Den uses it instead of this sign-in. Remove it to publish as "+printable(account.Login)+".")
			}
			return nil
		},
	}
}

func logoutCommand() *cobra.Command {
	return &cobra.Command{
		Use:   "logout",
		Short: "Sign out of the registry on this computer",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			client, credentials, err := registryAndCredentials()
			if err != nil {
				return err
			}
			client.Token = credentials.Token(client.Base)
			if client.Token == "" {
				return registry.ErrSignedOut
			}
			// This computer forgets the token even when the registry cannot be reached
			revoked := client.Revoke()
			if err := credentials.Set(client.Base, ""); err != nil {
				return err
			}
			fmt.Fprintln(cmd.OutOrStdout(), style.Out.Status("Signed out", "of "+host(client)))
			if revoked != nil {
				return fmt.Errorf("the token may still work, so also sign this computer out on the registry's website: %w", revoked)
			}
			return nil
		},
	}
}

func whoamiCommand() *cobra.Command {
	return &cobra.Command{
		Use:   "whoami",
		Short: "Show who you are signed in as",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			client, err := registry.FromEnvironment()
			if err != nil {
				return err
			}
			account, err := client.Whoami()
			if err != nil {
				return err
			}
			fmt.Fprintf(cmd.OutOrStdout(), "%s on %s\n", describe(account), host(client))
			return nil
		},
	}
}

func registryAndCredentials() (*registry.Client, *registry.Credentials, error) {
	client, err := registry.FromEnvironment()
	if err != nil {
		return nil, nil, err
	}
	credentials, err := registry.OpenCredentials()
	return client, credentials, err
}

func describe(a *registry.Account) string {
	text := printable(a.Name)
	if a.Name != a.Login {
		text += " (" + printable(a.Login) + ")"
	}
	if a.Verified {
		text += ", verified"
	}
	return text
}

func host(c *registry.Client) string {
	if u, err := url.Parse(c.Base); err == nil && u.Host != "" {
		return u.Host
	}
	return c.Base
}

// printable leaves out what could control the terminal: the text comes from a server.
func printable(text string) string {
	return strings.Map(func(r rune) rune {
		if unicode.IsPrint(r) {
			return r
		}
		return -1
	}, text)
}

// openBrowser tries; the address is on the screen when it does not work. Tests, and people
// who sign in from another computer, turn it off with BROWSER=none.
func openBrowser(address string) {
	if os.Getenv("BROWSER") == "none" {
		return
	}
	var command *exec.Cmd
	switch runtime.GOOS {
	case "windows":
		command = exec.Command("rundll32", "url.dll,FileProtocolHandler", address)
	case "darwin":
		command = exec.Command("open", address)
	default:
		command = exec.Command("xdg-open", address)
	}
	if command.Start() == nil {
		go func() { _ = command.Wait() }()
	}
}
