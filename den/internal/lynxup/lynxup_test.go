package lynxup

import (
	"archive/tar"
	"archive/zip"
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/thelynxden/lynx/den/internal/style"
)

// The test program stands in for lynxc: a copy of it prints the version in its toolchain's
// lib/stdlib/version.
func TestMain(m *testing.M) {
	exe, _ := os.Executable()
	if strings.HasPrefix(filepath.Base(exe), "lynxc") {
		if len(os.Args) > 1 && os.Args[1] == "wait" {
			fmt.Println("waiting")
			io.Copy(io.Discard, os.Stdin)
			return
		}
		version, err := os.ReadFile(filepath.Join(filepath.Dir(filepath.Dir(exe)), "lib", "stdlib", "version"))
		if err != nil {
			os.Exit(1)
		}
		fmt.Printf("lynxc %s\n", version)
		return
	}
	style.Configure("never")
	os.Exit(m.Run())
}

func toolchainFiles(t *testing.T, version string) map[string][]byte {
	t.Helper()
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	itself, err := os.ReadFile(exe)
	if err != nil {
		t.Fatal(err)
	}
	suffix := ""
	if runtime.GOOS == "windows" {
		suffix = ".exe"
	}
	return map[string][]byte{
		"bin/lynxc" + suffix:       itself,
		"bin/lynxup" + suffix:      []byte("lynxup " + version),
		"lib/stdlib/version":       []byte(version),
		"lib/stdlib/" + version:    []byte("only in this version"),
		"share/doc/lynx/README.md": []byte("read me"),
	}
}

func installed(t *testing.T, version string) string {
	t.Helper()
	root := filepath.Join(t.TempDir(), "Lynx here")
	for name, content := range toolchainFiles(t, version) {
		path := filepath.Join(root, filepath.FromSlash(name))
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, content, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	return root
}

func archiveOf(t *testing.T, name string, files map[string][]byte) []byte {
	t.Helper()
	var out bytes.Buffer
	check := func(err error) {
		if err != nil {
			t.Fatal(err)
		}
	}
	if strings.HasSuffix(name, ".zip") {
		w := zip.NewWriter(&out)
		for path, content := range files {
			f, err := w.Create(path)
			check(err)
			_, err = f.Write(content)
			check(err)
		}
		check(w.Close())
		return out.Bytes()
	}
	z, _ := gzip.NewWriterLevel(&out, gzip.BestSpeed)
	w := tar.NewWriter(z)
	for path, content := range files {
		check(w.WriteHeader(&tar.Header{Name: path, Mode: 0o755, Size: int64(len(content)), Typeflag: tar.TypeReg}))
		_, err := w.Write(content)
		check(err)
	}
	check(w.Close())
	check(z.Close())
	return out.Bytes()
}

// release serves files as version `version`, which is also the latest.
func release(t *testing.T, version string, files map[string][]byte) *Releases {
	t.Helper()
	var sums strings.Builder
	for name, content := range files {
		fmt.Fprintf(&sums, "%x  %s\n", sha256.Sum256(content), name)
	}
	if _, ok := files["SHA256SUMS"]; !ok {
		files["SHA256SUMS"] = []byte(sums.String())
	}
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/latest" {
			http.Redirect(w, r, "/tag/v"+version, http.StatusFound)
			return
		}
		if content, ok := files[strings.TrimPrefix(r.URL.Path, "/download/v"+version+"/")]; ok {
			w.Write(content)
			return
		}
		http.NotFound(w, r)
	}))
	t.Cleanup(server.Close)
	return &Releases{Base: server.URL, HTTP: client()}
}

func newTest(t *testing.T, root string, kind Kind, releases *Releases) (*updater, *strings.Builder) {
	out := &strings.Builder{}
	return &updater{
		installation: &Installation{Root: root, Kind: kind, run: func(name string, _ ...string) error {
			t.Errorf("ran %s", name)
			return nil
		}},
		releases: releases,
		out:      out,
	}, out
}

func archiveName(t *testing.T, version string) string {
	t.Helper()
	name, err := (&Installation{Kind: Archive}).asset(version, runtime.GOOS, runtime.GOARCH)
	if err != nil {
		t.Fatal(err)
	}
	return name
}

func packed(t *testing.T, version string) (string, []byte) {
	name := archiveName(t, version)
	files := map[string][]byte{}
	for path, content := range toolchainFiles(t, version) {
		files["lynx-"+version+"/"+path] = content
	}
	return name, archiveOf(t, name, files)
}

func exists(parts ...string) bool {
	_, err := os.Stat(filepath.Join(parts...))
	return err == nil
}

func TestUpdatesAnArchiveWhileItRuns(t *testing.T) {
	root := installed(t, "0.1.1")
	name, content := packed(t, "0.1.10")
	if err := os.WriteFile(filepath.Join(root, "mine.txt"), nil, 0o644); err != nil {
		t.Fatal(err)
	}
	running := exec.Command(lynxc(root), "wait")
	stdin, _ := running.StdinPipe()
	stdout, _ := running.StdoutPipe()
	if err := running.Start(); err != nil {
		t.Fatal(err)
	}
	defer func() { stdin.Close(); running.Wait() }()
	io.ReadFull(stdout, make([]byte, len("waiting")))

	u, out := newTest(t, root, Archive, release(t, "0.1.10", map[string][]byte{name: content}))
	if err := u.check(); err != nil || !strings.Contains(out.String(), "Available Lynx 0.1.10 (installed: 0.1.1)") {
		t.Fatalf("check: %v\n%s", err, out)
	}
	if err := u.update("", false); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(out.String(), "Installed Lynx 0.1.10 (was 0.1.1)") || strings.Contains(out.String(), "warning") {
		t.Errorf("printed %s", out)
	}
	if exists(root, "lib", "stdlib", "0.1.1") || !exists(root, "lib", "stdlib", "0.1.10") {
		t.Error("the standard library is not the new version's alone")
	}
	if !exists(root, "mine.txt") {
		t.Error("the user's file is gone")
	}
	stdin.Close()
	running.Wait()

	out.Reset()
	if err := u.update("", false); err != nil || !strings.Contains(out.String(), "Lynx 0.1.10 is up to date") {
		t.Errorf("second update: %v\n%s", err, out)
	}
	if left, _ := filepath.Glob(filepath.Join(root, "*", "*"+oldSuffix)); len(left) > 0 {
		t.Errorf("left behind: %v", left)
	}
}

func TestKeepsTheOldVersionWhenSomethingIsWrong(t *testing.T) {
	name, good := packed(t, "0.2.0")
	sum := fmt.Sprintf("%x  %s\n", sha256.Sum256(good), name)
	without := archiveOf(t, name, map[string][]byte{"lynx/readme": nil})
	outside := archiveOf(t, name, map[string][]byte{"lynx/../../../evil": nil})
	for title, test := range map[string]struct {
		files map[string][]byte
		want  string
	}{
		"changed":     {map[string][]byte{name: append([]byte("x"), good...), "SHA256SUMS": []byte(sum)}, "is not the file that was released"},
		"not listed":  {map[string][]byte{name: good, "SHA256SUMS": []byte("")}, "does not have"},
		"no such":     {map[string][]byte{}, "does not have"},
		"no compiler": {map[string][]byte{name: without}, "has no lynxc"},
		"outside":     {map[string][]byte{name: outside}, "outside its directory"},
	} {
		t.Run(title, func(t *testing.T) {
			root := installed(t, "0.1.1")
			u, _ := newTest(t, root, Archive, release(t, "0.2.0", test.files))
			err := u.update("", false)
			if err == nil || !strings.Contains(err.Error(), test.want) {
				t.Errorf("got %v, want %q", err, test.want)
			}
			if version, err := u.installation.Version(); version != "0.1.1" {
				t.Errorf("now %s, %v", version, err)
			}
		})
	}
}

// Antivirus software opens programs for a moment after they are written, and Windows does not
// rename a file while somebody has it open.
func TestWaitsForAFileThatIsBrieflyInUse(t *testing.T) {
	root := installed(t, "0.1.1")
	name, content := packed(t, "0.2.0")
	scanned, err := os.Open(lynxc(root))
	if err != nil {
		t.Fatal(err)
	}
	time.AfterFunc(time.Second, func() { scanned.Close() })
	u, _ := newTest(t, root, Archive, release(t, "0.2.0", map[string][]byte{name: content}))
	if err := u.update("", false); err != nil {
		t.Error(err)
	}
}

func TestPutsTheOldFilesBack(t *testing.T) {
	root := installed(t, "0.1.1")
	if err := replace(root, filepath.Join(root, "missing")); err == nil {
		t.Fatal("it replaced with nothing")
	}
	version, err := (&Installation{Root: root}).Version()
	if version != "0.1.1" || !exists(root, "share", "doc", "lynx", "README.md") {
		t.Errorf("%s, %v", version, err)
	}
}

func TestDoesNotGoBackByItself(t *testing.T) {
	root := installed(t, "0.2.0")
	u, out := newTest(t, root, Archive, release(t, "0.1.1", map[string][]byte{}))
	if err := u.update("", false); err != nil || !strings.Contains(out.String(), "Lynx 0.2.0 is up to date") {
		t.Errorf("%v\n%s", err, out)
	}
	if err := u.update("newest", false); err == nil || !strings.Contains(err.Error(), "not a version") {
		t.Errorf("got %v", err)
	}
}

func TestLeavesPackageManagersTheirFiles(t *testing.T) {
	root := installed(t, "0.1.1")
	for kind, want := range map[Kind]string{Homebrew: "brew upgrade lynx", Scoop: "scoop update lynx"} {
		u, _ := newTest(t, root, kind, release(t, "0.2.0", map[string][]byte{}))
		if err := u.update("", false); err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("%s: %v", kind, err)
		}
	}
}

func TestKinds(t *testing.T) {
	none := func(string) Kind { return "" }
	make := func(path string, files ...string) string {
		root := filepath.Join(t.TempDir(), filepath.FromSlash(path))
		os.MkdirAll(root, 0o755)
		for _, file := range files {
			os.WriteFile(filepath.Join(root, file), nil, 0o644)
		}
		return root
	}
	for _, test := range []struct {
		root, goos string
		owner      func(string) Kind
		want       Kind
	}{
		{make("Programs/Lynx", "uninstall.exe"), "windows", none, Setup},
		{make("lynx-0.1.1"), "windows", none, Archive},
		{make("scoop/apps/lynx/0.1.1"), "windows", none, Scoop},
		{make("usr/local/lynx", "uninstall.sh"), "darwin", none, Pkg},
		{make("opt/homebrew/Cellar/lynx/0.1.1/libexec"), "darwin", none, Homebrew},
		{make(".local/lib/lynx", "install.sh"), "darwin", none, Script},
		{make("usr/lib/lynx"), "linux", func(string) Kind { return Deb }, Deb},
		{make(".local/lib/lynx", "install.sh"), "linux", none, Script},
		{make("lynx-0.1.1", "install.sh"), "linux", none, Archive},
	} {
		if got := kindOf(test.root, test.goos, test.owner); got != test.want {
			t.Errorf("%s on %s: %s, not %s", test.root, test.goos, got, test.want)
		}
	}
}

// The files that v0.1.1 has.
func TestAssets(t *testing.T) {
	for _, test := range []struct {
		kind         Kind
		goos, goarch string
		want         string
	}{
		{Setup, "windows", "amd64", "lynx-0.1.1-windows-x64-setup.exe"},
		{Setup, "windows", "arm64", "lynx-0.1.1-windows-arm64-setup.exe"},
		{Archive, "windows", "amd64", "lynx-0.1.1-x86_64-pc-windows-msvc.zip"},
		{Pkg, "darwin", "arm64", "lynx-0.1.1-macos-arm64.pkg"},
		{Pkg, "darwin", "amd64", "lynx-0.1.1-macos-x86_64.pkg"},
		{Script, "darwin", "arm64", "lynx-0.1.1-aarch64-apple-darwin.tar.gz"},
		{Deb, "linux", "amd64", "lynx_0.1.1_amd64.deb"},
		{Deb, "linux", "arm64", "lynx_0.1.1_arm64.deb"},
		{RPM, "linux", "amd64", "lynx-0.1.1-1.x86_64.rpm"},
		{Arch, "linux", "arm64", "lynx-0.1.1-1-aarch64.pkg.tar.zst"},
		{Script, "linux", "arm64", "lynx-0.1.1-aarch64-unknown-linux-gnu.tar.gz"},
	} {
		got, err := (&Installation{Kind: test.kind}).asset("0.1.1", test.goos, test.goarch)
		if err != nil || got != test.want {
			t.Errorf("%s, %v, not %s", got, err, test.want)
		}
	}
	if _, err := (&Installation{Kind: Archive}).asset("0.1.1", "freebsd", "amd64"); err == nil {
		t.Error("there is no FreeBSD release")
	}
}

func TestPackageCommands(t *testing.T) {
	for kind, want := range map[Kind]string{
		Deb:  "dpkg -i f",
		RPM:  "rpm -U --oldpackage --replacepkgs --nosignature f",
		Arch: "pacman -U --noconfirm f",
		Pkg:  "installer -pkg f -target /",
	} {
		var ran string
		i := &Installation{Kind: kind, run: func(name string, args ...string) error {
			ran = strings.TrimPrefix(name+" "+strings.Join(args, " "), "sudo ")
			return nil
		}}
		if err := i.install("f", "0.1.1", t.TempDir()); err != nil || ran != want {
			t.Errorf("ran %q (%v), not %q", ran, err, want)
		}
	}
}

func TestOnlyProtectedAddresses(t *testing.T) {
	for base, ok := range map[string]bool{
		"":                         true,
		"https://mirror.example/r": true,
		"http://127.0.0.1:8766":    true,
		"http://mirror.example/r":  false,
		"file:///tmp":              false,
	} {
		t.Setenv("LYNXUP_RELEASES", base)
		if _, err := ReleasesFromEnvironment(); (err == nil) != ok {
			t.Errorf("%q: %v", base, err)
		}
	}
	server := httptest.NewServer(http.RedirectHandler("http://example.invalid/file", http.StatusFound))
	defer server.Close()
	if _, err := (&Releases{Base: server.URL, HTTP: client()}).get("0.1.1", "file"); err == nil || !strings.Contains(err.Error(), "not an https:// address") {
		t.Errorf("got %v", err)
	}
}
