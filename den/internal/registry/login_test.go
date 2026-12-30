package registry

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

const publicRegistry = "https://den.lynxlang.dev/registry"

func TestDefaultRegistryAndTokens(t *testing.T) {
	t.Setenv("LYNX_HOME", t.TempDir())
	t.Setenv("LYNX_REGISTRY", "")
	t.Setenv("LYNX_REGISTRY_TOKEN", "")
	client, err := FromEnvironment()
	if err != nil || client.Base != publicRegistry || client.Token != "" {
		t.Fatalf("got %+v, %v", client, err)
	}
	credentials, err := OpenCredentials()
	if err != nil {
		t.Fatal(err)
	}
	if err := credentials.Set(publicRegistry+"/", "mine"); err != nil {
		t.Fatal(err)
	}
	if client, _ = FromEnvironment(); client.Token != "mine" {
		t.Fatalf("the saved token is not used: %q", client.Token)
	}
	if info, err := os.Stat(credentials.path); err != nil || runtime.GOOS != "windows" && info.Mode().Perm() != 0o600 {
		t.Fatalf("the file is not private: %v, %v", info, err)
	}
	// One registry's token never goes to another
	t.Setenv("LYNX_REGISTRY", "https://other.example/registry")
	if client, _ = FromEnvironment(); client.Token != "" {
		t.Fatal("the token went to another registry")
	}
	t.Setenv("LYNX_REGISTRY", "")
	t.Setenv("LYNX_REGISTRY_TOKEN", "from CI")
	if client, _ = FromEnvironment(); client.Token != "from CI" {
		t.Fatal("LYNX_REGISTRY_TOKEN comes first")
	}
	t.Setenv("LYNX_REGISTRY_TOKEN", "")
	if err := credentials.Set(publicRegistry, ""); err != nil {
		t.Fatal(err)
	}
	if client, _ = FromEnvironment(); client.Token != "" {
		t.Fatal("the token is still there")
	}
	if left, _ := filepath.Glob(filepath.Join(filepath.Dir(credentials.path), "*.tmp")); len(left) > 0 {
		t.Fatalf("left behind: %v", left)
	}
}

func TestLogin(t *testing.T) {
	asked, page := 0, ""
	mux := http.NewServeMux()
	answer := func(w http.ResponseWriter, status int, value any) {
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(status)
		_ = json.NewEncoder(w).Encode(value)
	}
	mux.HandleFunc("POST /r/-/login", func(w http.ResponseWriter, r *http.Request) {
		answer(w, 200, map[string]any{"code": "BCDF-GHJK", "secret": "s", "url": page, "interval": 0, "expires_in": 30})
	})
	mux.HandleFunc("POST /r/-/login/finish", func(w http.ResponseWriter, r *http.Request) {
		if asked++; asked < 3 {
			answer(w, 202, map[string]any{"waiting": true})
			return
		}
		answer(w, 200, map[string]any{"token": "t", "login": "ada", "name": "Ada"})
	})
	mux.HandleFunc("GET /r/-/account", func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer t" {
			http.Error(w, "no", http.StatusUnauthorized)
			return
		}
		answer(w, 200, map[string]any{"login": "ada", "name": "Ada", "verified": true})
	})
	server := httptest.NewServer(mux)
	defer server.Close()
	client := &Client{Base: server.URL + "/r", HTTP: server.Client()}

	page = "https://elsewhere.example/connect"
	if _, err := client.StartLogin("laptop"); err == nil || !strings.Contains(err.Error(), "not its own") {
		t.Fatalf("a page on another site must be refused, got %v", err)
	}
	page = server.URL + "/connect?code=BCDF-GHJK"
	login, err := client.StartLogin("laptop")
	if err != nil {
		t.Fatal(err)
	}
	token, account, err := client.Wait(context.Background(), login)
	if err != nil || token != "t" || account.Login != "ada" || asked != 3 {
		t.Fatalf("got %q, %+v, %v after %d questions", token, account, err, asked)
	}
	client.Token = "old"
	if _, err := client.Whoami(); err != ErrSignedOut {
		t.Fatalf("got %v", err)
	}
	client.Token = token
	if account, err := client.Whoami(); err != nil || !account.Verified {
		t.Fatalf("got %+v, %v", account, err)
	}
	for base, part := range map[string]string{"file:///x": "needs no sign-in", "http://example.com/r": "needs an https://"} {
		if _, err := (&Client{Base: base, HTTP: server.Client()}).StartLogin("x"); err == nil || !strings.Contains(err.Error(), part) {
			t.Errorf("%s: got %v", base, err)
		}
	}
}
