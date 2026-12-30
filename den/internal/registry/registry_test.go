package registry

import (
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
)

// fakeRegistry is an HTTP registry that keeps packages in memory and requires a token
// for uploads, as docs/Registry.md describes.
type fakeRegistry struct {
	mu       sync.Mutex
	archives map[string][]byte
	indexes  map[string]*Index
}

func newFake() *fakeRegistry {
	return &fakeRegistry{archives: map[string][]byte{}, indexes: map[string]*Index{}}
}

func (f *fakeRegistry) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	f.mu.Lock()
	defer f.mu.Unlock()
	parts := strings.Split(strings.Trim(r.URL.Path, "/"), "/")
	if len(parts) != 2 {
		http.NotFound(w, r)
		return
	}
	name, file := parts[0], parts[1]
	switch r.Method {
	case http.MethodGet:
		if file == "index.json" {
			index, ok := f.indexes[name]
			if !ok {
				http.NotFound(w, r)
				return
			}
			json.NewEncoder(w).Encode(index)
			return
		}
		data, ok := f.archives[name+"/"+file]
		if !ok {
			http.NotFound(w, r)
			return
		}
		w.Write(data)
	case http.MethodPut:
		if r.Header.Get("Authorization") != "Bearer secret" {
			http.Error(w, "bad token", http.StatusUnauthorized)
			return
		}
		version := strings.TrimSuffix(file, ".tar.gz")
		if _, ok := f.archives[name+"/"+file]; ok {
			http.Error(w, "exists", http.StatusConflict)
			return
		}
		data, _ := io.ReadAll(r.Body)
		f.archives[name+"/"+file] = data
		index, ok := f.indexes[name]
		if !ok {
			index = &Index{Name: name}
			f.indexes[name] = index
		}
		index.Versions = append(index.Versions, Release{Version: version, SHA256: Hash(data), Dependencies: []Requirement{}})
		w.WriteHeader(http.StatusCreated)
	default:
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
	}
}

func packageDir(t *testing.T) string {
	t.Helper()
	dir := t.TempDir()
	files := map[string]string{
		"lynx.yaml":         "Project:\n  Name: tool\n  Version: 1.0.0\n",
		"src/main.lynx":     "export integer answer()\n{\n    return 42;\n}\n",
		"build/tool.exe":    "not part of the package",
		".git/HEAD":         "not part of the package",
		".lynx/cache/entry": "not part of the package",
	}
	for name, content := range files {
		path := filepath.Join(dir, filepath.FromSlash(name))
		os.MkdirAll(filepath.Dir(path), 0o755)
		os.WriteFile(path, []byte(content), 0o644)
	}
	return dir
}

func TestArchivesAreDeterministicAndSkipNonSources(t *testing.T) {
	dir := packageDir(t)
	first, err := Pack(dir, "build/", nil)
	if err != nil {
		t.Fatal(err)
	}
	second, _ := Pack(dir, "build/", nil)
	if !bytes.Equal(first, second) {
		t.Error("packing the same files twice gave different bytes")
	}
	dest := t.TempDir()
	if err := Unpack(first, dest); err != nil {
		t.Fatal(err)
	}
	files, _ := Files(dest, "")
	if got := strings.Join(files, " "); got != "lynx.yaml src/main.lynx" {
		t.Errorf("unpacked files: %s", got)
	}
}

func TestHTTPRegistry(t *testing.T) {
	server := httptest.NewServer(newFake())
	defer server.Close()
	client := &Client{Base: server.URL, Token: "secret", HTTP: server.Client()}
	archive, _ := Pack(packageDir(t), "build/", nil)
	if err := client.Publish("tool", "1.0.0", archive, nil); err != nil {
		t.Fatal(err)
	}
	if err := client.Publish("tool", "1.0.0", archive, nil); err != ErrExists {
		t.Errorf("republishing: got %v, want ErrExists", err)
	}
	if err := (&Client{Base: server.URL, Token: "wrong", HTTP: server.Client()}).Publish("tool", "2.0.0", archive, nil); err == nil || !strings.Contains(err.Error(), "refused the token") {
		t.Errorf("a wrong token: got %v", err)
	}
	index, err := client.Index("tool")
	if err != nil {
		t.Fatal(err)
	}
	release, ok := index.Release("1.0.0")
	if !ok {
		t.Fatal("the published version is missing from the index")
	}
	data, err := client.Download("tool", release)
	if err != nil || !bytes.Equal(data, archive) {
		t.Errorf("download: %v", err)
	}
	release.SHA256 = strings.Repeat("0", 64)
	if _, err := client.Download("tool", release); err == nil || !strings.Contains(err.Error(), "does not match") {
		t.Errorf("a wrong hash must fail: %v", err)
	}
	if _, err := client.Index("missing"); err == nil || !strings.Contains(err.Error(), "no package `missing`") {
		t.Errorf("a missing package: %v", err)
	}
}

func TestDirectoryRegistry(t *testing.T) {
	dir := t.TempDir()
	client := &Client{Base: "file://" + filepath.ToSlash(dir)}
	archive, _ := Pack(packageDir(t), "build/", nil)
	deps := []Requirement{{Name: "other", Version: "0.2.0"}}
	for _, version := range []string{"1.10.0", "1.2.0"} {
		if err := client.Publish("tool", version, archive, deps); err != nil {
			t.Fatal(err)
		}
	}
	index, err := client.Index("tool")
	if err != nil {
		t.Fatal(err)
	}
	if latest, _ := index.Latest(); latest != "1.10.0" {
		t.Errorf("latest: %s", latest)
	}
	if index.Versions[0].Version != "1.2.0" || index.Versions[0].Dependencies[0].Name != "other" {
		t.Errorf("index: %+v", index)
	}
}
