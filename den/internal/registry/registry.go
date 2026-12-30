// Package registry talks to a Lynx package registry (docs/Registry.md).
//
// A registry is a tree of static files: `<name>/index.json` lists a package's versions,
// and `<name>/<version>.tar.gz` holds each one. It can be served over HTTP(S), or be a
// directory (`file://`), which also serves as an offline mirror and in tests.
package registry

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"time"

	"golang.org/x/mod/semver"

	"github.com/thelynxden/lynx/den/internal/settings"
)

// Index is `<name>/index.json`.
type Index struct {
	Name     string    `json:"name"`
	Versions []Release `json:"versions"`
}

// Release is one published version.
type Release struct {
	Version string `json:"version"`
	// SHA256 is the hash of the archive, in hexadecimal.
	SHA256 string `json:"sha256"`
	// Dependencies are the release's registry dependencies, so resolution needs no
	// downloads.
	Dependencies []Requirement `json:"dependencies"`
}

// Requirement is a dependency on at least `Version` of a package.
type Requirement struct {
	Name    string `json:"name"`
	Version string `json:"version"`
}

// Client reads from, and publishes to, one registry.
type Client struct {
	// Base is the registry's address: `https://...` or `file://...`.
	Base  string
	Token string
	HTTP  *http.Client
}

// FromEnvironment is the registry in LYNX_REGISTRY, or else in the setting `registry`
// (`den config`), which is the public one by default. Its token is
// LYNX_REGISTRY_TOKEN, or else the one `den login` saved for this registry.
func FromEnvironment() (*Client, error) {
	base, err := settings.Value("registry")
	if err != nil {
		return nil, err
	}
	c := &Client{Base: base, Token: os.Getenv("LYNX_REGISTRY_TOKEN"), HTTP: &http.Client{Timeout: 60 * time.Second}}
	if c.Token == "" && c.directory() == "" {
		credentials, err := OpenCredentials()
		if err != nil {
			return nil, err
		}
		c.Token = credentials.Token(c.Base)
	}
	return c, nil
}

// directory is the path of a `file://` registry, or "".
func (c *Client) directory() string {
	if !strings.HasPrefix(c.Base, "file://") {
		return ""
	}
	dir := strings.TrimPrefix(c.Base, "file://")
	// file:///C:/registry on Windows
	if len(dir) > 2 && dir[0] == '/' && dir[2] == ':' {
		dir = dir[1:]
	}
	return filepath.FromSlash(dir)
}

func (c *Client) get(relative string) ([]byte, error) {
	if dir := c.directory(); dir != "" {
		data, err := os.ReadFile(filepath.Join(dir, filepath.FromSlash(relative)))
		if errors.Is(err, os.ErrNotExist) {
			return nil, errNotFound
		}
		return data, err
	}
	address, err := url.JoinPath(c.Base, relative)
	if err != nil {
		return nil, err
	}
	response, err := c.HTTP.Get(address)
	if err != nil {
		return nil, fmt.Errorf("cannot reach the registry: %w", err)
	}
	defer response.Body.Close()
	if response.StatusCode == http.StatusNotFound {
		return nil, errNotFound
	}
	if response.StatusCode != http.StatusOK {
		return nil, fmt.Errorf("the registry answered %s for %s", response.Status, address)
	}
	return io.ReadAll(io.LimitReader(response.Body, 1<<30))
}

var errNotFound = errors.New("not found")

// Index lists the published versions of a package.
func (c *Client) Index(name string) (*Index, error) {
	data, err := c.get(name + "/index.json")
	if errors.Is(err, errNotFound) {
		return nil, fmt.Errorf("the registry has no package `%s`", name)
	}
	if err != nil {
		return nil, err
	}
	var index Index
	if err := json.Unmarshal(data, &index); err != nil {
		return nil, fmt.Errorf("the registry's index of `%s` is invalid: %w", name, err)
	}
	return &index, nil
}

// Release finds one version in an index.
func (i *Index) Release(version string) (*Release, bool) {
	for k := range i.Versions {
		if i.Versions[k].Version == version {
			return &i.Versions[k], true
		}
	}
	return nil, false
}

// Latest is the highest version in an index.
func (i *Index) Latest() (string, bool) {
	best := ""
	for _, r := range i.Versions {
		if best == "" || semver.Compare("v"+r.Version, "v"+best) > 0 {
			best = r.Version
		}
	}
	return best, best != ""
}

// Download fetches a version's archive and checks it against the index.
func (c *Client) Download(name string, release *Release) ([]byte, error) {
	data, err := c.get(name + "/" + release.Version + ".tar.gz")
	if errors.Is(err, errNotFound) {
		return nil, fmt.Errorf("the registry has no archive for `%s` %s", name, release.Version)
	}
	if err != nil {
		return nil, err
	}
	if got := Hash(data); got != release.SHA256 {
		return nil, fmt.Errorf("the archive of `%s` %s does not match its published hash (got %s, published %s)", name, release.Version, got, release.SHA256)
	}
	return data, nil
}

// Hash is the SHA-256 of some bytes, in hexadecimal.
func Hash(data []byte) string {
	sum := sha256.Sum256(data)
	return hex.EncodeToString(sum[:])
}

// ErrExists means the version is already published; versions never change.
var ErrExists = errors.New("this version is already published; publish a new version instead")

// Publish uploads a version's archive. An HTTP registry derives the index entry from the
// archive's lynx.yaml; a directory registry is updated here.
func (c *Client) Publish(name, version string, archive []byte, deps []Requirement) error {
	if dir := c.directory(); dir != "" {
		return publishToDirectory(filepath.Join(dir, name), name, version, archive, deps)
	}
	if c.Token == "" {
		return ErrSignedOut
	}
	address, err := url.JoinPath(c.Base, name, version+".tar.gz")
	if err != nil {
		return err
	}
	request, err := http.NewRequest(http.MethodPut, address, bytes.NewReader(archive))
	if err != nil {
		return err
	}
	request.Header.Set("Authorization", "Bearer "+c.Token)
	request.Header.Set("Content-Type", "application/gzip")
	response, err := c.HTTP.Do(request)
	if err != nil {
		return fmt.Errorf("cannot reach the registry: %w", err)
	}
	defer response.Body.Close()
	body, _ := io.ReadAll(io.LimitReader(response.Body, 4096))
	switch response.StatusCode {
	case http.StatusOK, http.StatusCreated:
		return nil
	case http.StatusConflict:
		return ErrExists
	case http.StatusUnauthorized:
		if os.Getenv("LYNX_REGISTRY_TOKEN") != "" {
			return errors.New("the registry refused the token in LYNX_REGISTRY_TOKEN; make a new one on its website")
		}
		return errors.New("the registry refused the token of your sign-in: run `den login`")
	case http.StatusForbidden:
		return fmt.Errorf("the registry refused: %s", strings.TrimSpace(string(body)))
	}
	return fmt.Errorf("the registry answered %s: %s", response.Status, strings.TrimSpace(string(body)))
}

func publishToDirectory(dir, name, version string, archive []byte, deps []Requirement) error {
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return err
	}
	indexPath := filepath.Join(dir, "index.json")
	index := Index{Name: name}
	if data, err := os.ReadFile(indexPath); err == nil {
		if err := json.Unmarshal(data, &index); err != nil {
			return fmt.Errorf("%s is invalid: %w", indexPath, err)
		}
	}
	if _, exists := index.Release(version); exists {
		return ErrExists
	}
	if deps == nil {
		deps = []Requirement{}
	}
	index.Versions = append(index.Versions, Release{Version: version, SHA256: Hash(archive), Dependencies: deps})
	sort.Slice(index.Versions, func(a, b int) bool {
		return semver.Compare("v"+index.Versions[a].Version, "v"+index.Versions[b].Version) < 0
	})
	if err := os.WriteFile(filepath.Join(dir, version+".tar.gz"), archive, 0o644); err != nil {
		return err
	}
	data, err := json.MarshalIndent(index, "", "  ")
	if err != nil {
		return err
	}
	return os.WriteFile(indexPath, append(data, '\n'), 0o644)
}
