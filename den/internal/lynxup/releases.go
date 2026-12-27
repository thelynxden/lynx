package lynxup

import (
	"bufio"
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"path"
	"path/filepath"
	"regexp"
	"strings"
	"time"
)

// Default is where Lynx's releases are.
const Default = "https://github.com/thelynxden/lynx/releases"

// Releases is a GitHub releases page, or something with its addresses: `<base>/latest`
// redirects to `<base>/tag/v<version>`, and files are at `<base>/download/v<version>/`.
type Releases struct {
	Base string
	HTTP *http.Client
}

// ReleasesFromEnvironment is LYNXUP_RELEASES, for mirrors and tests, or the real ones.
func ReleasesFromEnvironment() (*Releases, error) {
	base := strings.TrimRight(os.Getenv("LYNXUP_RELEASES"), "/")
	if base == "" {
		base = Default
	}
	u, err := url.Parse(base)
	if err != nil {
		return nil, fmt.Errorf("LYNXUP_RELEASES: %w", err)
	}
	if err := protected(u); err != nil {
		return nil, fmt.Errorf("LYNXUP_RELEASES: %w", err)
	}
	return &Releases{Base: base, HTTP: client()}, nil
}

// protected refuses addresses whose answers somebody on the way could change: what comes
// from them is run.
func protected(u *url.URL) error {
	host := u.Hostname()
	if u.Scheme == "https" || u.Scheme == "http" && (host == "localhost" || host == "127.0.0.1") {
		return nil
	}
	return fmt.Errorf("%s is not an https:// address", u.Redacted())
}

func client() *http.Client {
	return &http.Client{
		Timeout: 15 * time.Minute,
		CheckRedirect: func(request *http.Request, via []*http.Request) error {
			if len(via) > 10 {
				return errors.New("too many redirects")
			}
			return protected(request.URL)
		},
	}
}

var versionPattern = regexp.MustCompile(`^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$`)

// parseWanted accepts `0.1.2` and `v0.1.2`; "" stays "".
func parseWanted(text string) (string, error) {
	version := strings.TrimPrefix(text, "v")
	if text != "" && !versionPattern.MatchString(version) {
		return "", fmt.Errorf("`%s` is not a version like 0.1.2", text)
	}
	return version, nil
}

// Latest is the newest release's version, read from where `latest` redirects to: unlike
// GitHub's API, that has no limit for each address.
func (r *Releases) Latest() (string, error) {
	direct := *r.HTTP
	direct.CheckRedirect = func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
	response, err := direct.Get(r.Base + "/latest")
	if err != nil {
		return "", fmt.Errorf("cannot look for new versions: %w", err)
	}
	defer response.Body.Close()
	location, err := response.Location()
	if err != nil {
		return "", fmt.Errorf("cannot look for new versions: %s answered %s", r.Base, response.Status)
	}
	version, err := parseWanted(path.Base(location.Path))
	if err != nil || version == "" {
		return "", fmt.Errorf("cannot look for new versions: %s leads to %s", r.Base, location)
	}
	return version, nil
}

func (r *Releases) get(version, name string) (io.ReadCloser, error) {
	response, err := r.HTTP.Get(r.Base + "/download/v" + version + "/" + url.PathEscape(name))
	if err != nil {
		return nil, fmt.Errorf("cannot download %s: %w", name, err)
	}
	if response.StatusCode == http.StatusOK {
		return response.Body, nil
	}
	response.Body.Close()
	if response.StatusCode == http.StatusNotFound {
		return nil, fmt.Errorf("there is no %s in Lynx %s; https://github.com/thelynxden/lynx/releases lists the versions", name, version)
	}
	return nil, fmt.Errorf("cannot download %s: the server answered %s", name, response.Status)
}

// maxDownload is far above the size of any release file.
const maxDownload = 1 << 30

// Download saves a release's file in `dir`, and checks it against the release's SHA256SUMS.
func (r *Releases) Download(version, name, dir string) (string, error) {
	sums, err := r.get(version, "SHA256SUMS")
	if err != nil {
		return "", err
	}
	list, err := io.ReadAll(io.LimitReader(sums, 1<<20))
	sums.Close()
	if err != nil {
		return "", err
	}
	want, err := checksum(list, name)
	if err != nil {
		return "", err
	}
	body, err := r.get(version, name)
	if err != nil {
		return "", err
	}
	defer body.Close()
	target := filepath.Join(dir, name)
	file, err := os.OpenFile(target, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
	if err != nil {
		return "", err
	}
	hash := sha256.New()
	_, err = io.Copy(io.MultiWriter(file, hash), io.LimitReader(body, maxDownload))
	if err := errors.Join(err, file.Close()); err != nil {
		return "", fmt.Errorf("cannot download %s: %w", name, err)
	}
	if got := hex.EncodeToString(hash.Sum(nil)); got != want {
		os.Remove(target)
		return "", fmt.Errorf("%s is not the file that was released: its SHA-256 is %s, not %s. Nothing was installed", name, got, want)
	}
	return target, nil
}

// checksum finds a file's line in the output of sha256sum.
func checksum(list []byte, name string) (string, error) {
	lines := bufio.NewScanner(bytes.NewReader(list))
	for lines.Scan() {
		sum, file, ok := strings.Cut(lines.Text(), " ")
		// A `*` marks a file that was read as binary.
		if ok && strings.TrimLeft(file, " *") == name && len(sum) == 64 {
			return strings.ToLower(sum), nil
		}
	}
	return "", fmt.Errorf("the release's SHA256SUMS does not have %s, so it cannot be checked", name)
}
