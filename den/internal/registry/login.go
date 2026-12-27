package registry

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/thelynxden/lynx/den/internal/storage"
)

// Credentials are the tokens of `den login`, by registry address. They live in one file in
// the user's Den directory, never in a project, and only that user can read it.
type Credentials struct {
	path   string
	tokens map[string]string
}

type credentialsFile struct {
	Registries map[string]struct {
		Token string `json:"token"`
	} `json:"registries"`
}

// OpenCredentials reads the user's credentials; without a file there are none.
func OpenCredentials() (*Credentials, error) {
	home, err := storage.Default("", nil)
	if err != nil {
		return nil, err
	}
	c := &Credentials{path: filepath.Join(home.Root, "credentials.json"), tokens: map[string]string{}}
	data, err := os.ReadFile(c.path)
	if errors.Is(err, os.ErrNotExist) {
		return c, nil
	}
	if err != nil {
		return nil, err
	}
	var file credentialsFile
	if err := json.Unmarshal(data, &file); err != nil {
		return nil, fmt.Errorf("%s is invalid: %w; delete it and run `den login`", c.path, err)
	}
	for base, entry := range file.Registries {
		c.tokens[base] = entry.Token
	}
	return c, nil
}

// address makes `https://a/b/` and `https://a/b` the same registry.
func address(base string) string { return strings.TrimRight(base, "/") }

// Token is the token for a registry, or "".
func (c *Credentials) Token(base string) string { return c.tokens[address(base)] }

// Set remembers a registry's token, or forgets it when the token is "".
func (c *Credentials) Set(base, token string) error {
	if token == "" {
		delete(c.tokens, address(base))
	} else {
		c.tokens[address(base)] = token
	}
	registries := map[string]map[string]string{}
	for base, token := range c.tokens {
		registries[base] = map[string]string{"token": token}
	}
	data, err := json.MarshalIndent(map[string]any{"registries": registries}, "", "  ")
	if err != nil {
		return err
	}
	if err := os.MkdirAll(filepath.Dir(c.path), 0o755); err != nil {
		return err
	}
	// A new file that replaces the old one: a crash leaves one of them whole. CreateTemp
	// makes it readable for this user only.
	temporary, err := os.CreateTemp(filepath.Dir(c.path), "credentials-*.tmp")
	if err != nil {
		return err
	}
	defer os.Remove(temporary.Name())
	_, err = temporary.Write(append(data, '\n'))
	if err := errors.Join(err, temporary.Close()); err != nil {
		return err
	}
	return os.Rename(temporary.Name(), c.path)
}

// Account is who a token belongs to.
type Account struct {
	Login    string `json:"login"`
	Name     string `json:"name"`
	Verified bool   `json:"verified"`
}

// ErrSignedOut means the registry does not accept the token, or there is none.
var ErrSignedOut = errors.New("you are not signed in: run `den login`")

// Login is a sign-in that waits for the user to approve it in the browser.
type Login struct {
	// Code is what the user compares with the browser's page, which is at URL.
	Code string `json:"code"`
	URL  string `json:"url"`

	Secret    string `json:"secret"`
	Interval  int    `json:"interval"`
	ExpiresIn int    `json:"expires_in"`
}

// StartLogin asks the registry for a sign-in. `device` is the name this computer gets there.
func (c *Client) StartLogin(device string) (*Login, error) {
	if c.directory() != "" {
		return nil, errors.New("a directory registry needs no sign-in")
	}
	base, err := url.Parse(c.Base)
	if err != nil {
		return nil, err
	}
	if host := base.Hostname(); base.Scheme != "https" && host != "localhost" && host != "127.0.0.1" {
		return nil, errors.New("signing in needs an https:// registry: the token would travel unprotected")
	}
	var login Login
	status, err := c.call(context.Background(), http.MethodPost, "-/login", map[string]any{"device": device}, &login)
	if status == http.StatusNotFound || status == http.StatusMethodNotAllowed {
		return nil, errors.New("this registry has no `den login`; set LYNX_REGISTRY_TOKEN to a token from it")
	}
	if err != nil {
		return nil, err
	}
	// The browser opens this address, so it has to be a page of the registry itself
	page, err := url.Parse(login.URL)
	if err != nil || page.Scheme != base.Scheme || page.Host != base.Host {
		return nil, fmt.Errorf("the registry answered with an address that is not its own: %q", login.URL)
	}
	return &login, nil
}

// Wait returns the token once the user approves the sign-in.
func (c *Client) Wait(ctx context.Context, login *Login) (string, *Account, error) {
	ctx, cancel := context.WithTimeout(ctx, time.Duration(login.ExpiresIn)*time.Second)
	defer cancel()
	for {
		select {
		case <-ctx.Done():
			return "", nil, errors.New("nobody approved the sign-in in time; run `den login` again")
		case <-time.After(time.Duration(login.Interval) * time.Second):
		}
		var answer struct {
			Account
			Token string `json:"token"`
		}
		status, err := c.call(ctx, http.MethodPost, "-/login/finish", map[string]any{"secret": login.Secret}, &answer)
		if err != nil {
			if ctx.Err() != nil {
				continue
			}
			return "", nil, err
		}
		if status == http.StatusOK && answer.Token != "" {
			return answer.Token, &answer.Account, nil
		}
	}
}

// Whoami asks the registry whose token this is.
func (c *Client) Whoami() (*Account, error) {
	if c.Token == "" {
		return nil, ErrSignedOut
	}
	var account Account
	status, err := c.call(context.Background(), http.MethodGet, "-/account", nil, &account)
	if status == http.StatusUnauthorized {
		return nil, ErrSignedOut
	}
	return &account, err
}

// Revoke ends the token at the registry.
func (c *Client) Revoke() error {
	_, err := c.call(context.Background(), http.MethodDelete, "-/account", nil, nil)
	return err
}

// call sends JSON to one of the registry's own addresses, which start with `-/`.
func (c *Client) call(ctx context.Context, method, relative string, body, answer any) (int, error) {
	target, err := url.JoinPath(c.Base, relative)
	if err != nil {
		return 0, err
	}
	var content io.Reader
	if body != nil {
		data, err := json.Marshal(body)
		if err != nil {
			return 0, err
		}
		content = bytes.NewReader(data)
	}
	request, err := http.NewRequestWithContext(ctx, method, target, content)
	if err != nil {
		return 0, err
	}
	request.Header.Set("Content-Type", "application/json")
	if c.Token != "" {
		request.Header.Set("Authorization", "Bearer "+c.Token)
	}
	response, err := c.HTTP.Do(request)
	if err != nil {
		return 0, fmt.Errorf("cannot reach the registry: %w", err)
	}
	defer response.Body.Close()
	data, err := io.ReadAll(io.LimitReader(response.Body, 64<<10))
	if err != nil {
		return response.StatusCode, err
	}
	if response.StatusCode >= 300 {
		message := response.Status
		if strings.HasPrefix(response.Header.Get("Content-Type"), "text/plain") {
			message = strings.TrimSpace(string(data))
		}
		return response.StatusCode, fmt.Errorf("the registry refused: %s", message)
	}
	if answer == nil || len(data) == 0 {
		return response.StatusCode, nil
	}
	if err := json.Unmarshal(data, answer); err != nil {
		return response.StatusCode, fmt.Errorf("the registry's answer is invalid: %w", err)
	}
	return response.StatusCode, nil
}
