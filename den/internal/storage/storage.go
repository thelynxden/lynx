// Package storage locates Den's `.lynx` directory (Architecture §7).
package storage

import (
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"os"
	"path/filepath"

	"github.com/thelynxden/lynx/den/internal/config"
)

// Storage is a `.lynx` directory: caches, downloaded packages, and metadata.
type Storage struct {
	Root string
}

// Locate picks the storage directory: `LYNX_HOME` if set, then the project's
// configuration, then `.lynx` in the user's home directory. `getenv` and `home` are
// parameters so tests can control them.
func Locate(projectDir string, cfg *config.Config, getenv func(string) string, home func() (string, error)) (*Storage, error) {
	if dir := getenv("LYNX_HOME"); dir != "" {
		return &Storage{Root: dir}, nil
	}
	if cfg != nil && cfg.Storage.Mode == "Project" {
		return &Storage{Root: filepath.Join(projectDir, filepath.FromSlash(cfg.Storage.Directory))}, nil
	}
	dir, err := home()
	if err != nil || dir == "" {
		return nil, errors.New("cannot find the home directory for Den's storage; set LYNX_HOME")
	}
	return &Storage{Root: filepath.Join(dir, ".lynx")}, nil
}

// Default locates storage for this process.
func Default(projectDir string, cfg *config.Config) (*Storage, error) {
	return Locate(projectDir, cfg, os.Getenv, os.UserHomeDir)
}

// Dir is a subdirectory of the storage, created when needed:
// cache/compiler, cache/dependencies, cache/artifacts, packages, toolchains, metadata, tmp.
func (s *Storage) Dir(parts ...string) (string, error) {
	dir := filepath.Join(append([]string{s.Root}, parts...)...)
	return dir, os.MkdirAll(dir, 0o755)
}

// ProjectKey names a project's entries in shared (global) storage.
func ProjectKey(projectDir string) string {
	sum := sha256.Sum256([]byte(filepath.Clean(projectDir)))
	return filepath.Base(projectDir) + "-" + hex.EncodeToString(sum[:6])
}
