// Package deps resolves, fetches, and locks a project's dependencies (docs/TASKS.md
// T17.9 to T17.12).
//
// Dependencies come from local directories, git repositories, or the registry. Registry
// versions are chosen by minimal version selection, as in Go modules: each package gets
// the highest of the minimum versions anything in the graph asks for, which is simple and
// reproducible without a lock file. Directory and git dependencies of the project itself
// are fixed, and replace registry requirements on the same name.
package deps

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"sort"
	"strings"

	"github.com/thelynxden/lynx/den/internal/config"
	"github.com/thelynxden/lynx/den/internal/registry"
	"github.com/thelynxden/lynx/den/internal/storage"
	"golang.org/x/mod/semver"
)

// Package is a resolved dependency, fetched into a local directory.
type Package struct {
	Name    string
	Version string
	// Source is "registry", "path:<path>", or "git:<url>".
	Source string
	// Rev is a git dependency's `Tag` or `Commit` as written; Commit is what it named.
	Rev    string
	Commit string
	// Hash is "sha256:..." of the package's files, for registry and git packages.
	Hash   string
	Dir    string
	Config *config.Config
}

// Resolver fetches and selects packages for one project.
type Resolver struct {
	ProjectDir string
	Storage    *storage.Storage
	// Registry gives the registry client, the first time one is needed.
	Registry func() (*registry.Client, error)
	// Progress reports downloads; it may be nil.
	Progress func(message string)

	client  *registry.Client
	indexes map[string]*registry.Index
}

func (r *Resolver) say(format string, args ...any) {
	if r.Progress != nil {
		r.Progress(fmt.Sprintf(format, args...))
	}
}

func (r *Resolver) registry() (*registry.Client, error) {
	if r.client == nil {
		client, err := r.Registry()
		if err != nil {
			return nil, err
		}
		r.client = client
	}
	return r.client, nil
}

func (r *Resolver) index(name string) (*registry.Index, error) {
	if index, ok := r.indexes[name]; ok {
		return index, nil
	}
	client, err := r.registry()
	if err != nil {
		return nil, err
	}
	index, err := client.Index(name)
	if err != nil {
		return nil, err
	}
	if r.indexes == nil {
		r.indexes = map[string]*registry.Index{}
	}
	r.indexes[name] = index
	return index, nil
}

// requirement is a registry dependency on at least a version, and who asked.
type requirement struct {
	name, version, from string
}

// Resolve selects and fetches every dependency of `root`. With a lock that still fits
// lynx.yaml, it uses exactly the locked packages; otherwise it resolves again. It
// returns the packages, sorted by name, and the lock that describes them.
func (r *Resolver) Resolve(root *config.Config, lock *Lock) ([]*Package, *Lock, error) {
	if lock != nil && lock.Fits(root, r.ProjectDir) {
		packages, err := r.fetchLocked(lock)
		if err != nil {
			return nil, nil, err
		}
		return packages, lock, nil
	}
	packages, err := r.resolveFresh(root)
	if err != nil {
		return nil, nil, err
	}
	return packages, NewLock(packages, r.ProjectDir), nil
}

func (r *Resolver) resolveFresh(root *config.Config) ([]*Package, error) {
	fixed := map[string]*Package{}
	var pending []requirement
	// Directory and git dependencies, with the dependencies they bring.
	type local struct {
		dep  config.Dependency
		base string
		from string
	}
	queue := []local{}
	for _, dep := range root.Dependencies {
		switch dep.Kind() {
		case "registry":
			pending = append(pending, requirement{dep.Name, dep.Version, root.Project.Name})
		default:
			queue = append(queue, local{dep, r.ProjectDir, root.Project.Name})
		}
	}
	for len(queue) > 0 {
		item := queue[0]
		queue = queue[1:]
		source := sourceOf(item.dep, item.base, r.ProjectDir)
		if existing, ok := fixed[item.dep.Name]; ok {
			if existing.Source != source || existing.Rev != revOf(item.dep) {
				return nil, fmt.Errorf("dependency `%s` comes from both %s and %s (required by `%s`)", item.dep.Name, describe(existing.Source, existing.Rev), describe(source, revOf(item.dep)), item.from)
			}
			continue
		}
		pkg, err := r.fetchLocal(item.dep, item.base, "")
		if err != nil {
			return nil, err
		}
		fixed[pkg.Name] = pkg
		for _, dep := range pkg.Config.Dependencies {
			if dep.Kind() == "registry" {
				pending = append(pending, requirement{dep.Name, dep.Version, pkg.Name})
			} else {
				queue = append(queue, local{dep, pkg.Dir, pkg.Name})
			}
		}
	}
	// Minimal version selection over the registry requirements.
	selected := map[string]string{}
	visited := map[string]bool{}
	for len(pending) > 0 {
		req := pending[0]
		pending = pending[1:]
		if _, ok := fixed[req.name]; ok {
			continue
		}
		if current, ok := selected[req.name]; !ok || semver.Compare("v"+req.version, "v"+current) > 0 {
			selected[req.name] = req.version
		}
		key := req.name + "@" + req.version
		if visited[key] {
			continue
		}
		visited[key] = true
		index, err := r.index(req.name)
		if err != nil {
			return nil, fmt.Errorf("%w (required by `%s`)", err, req.from)
		}
		release, ok := index.Release(req.version)
		if !ok {
			return nil, fmt.Errorf("the registry has no version %s of `%s` (required by `%s`)", req.version, req.name, req.from)
		}
		for _, dep := range release.Dependencies {
			pending = append(pending, requirement{dep.Name, dep.Version, req.name})
		}
	}
	packages := make([]*Package, 0, len(fixed)+len(selected))
	for _, pkg := range fixed {
		packages = append(packages, pkg)
	}
	for name, version := range selected {
		pkg, err := r.fetchRegistry(name, version, "")
		if err != nil {
			return nil, err
		}
		packages = append(packages, pkg)
	}
	sort.Slice(packages, func(a, b int) bool { return packages[a].Name < packages[b].Name })
	return packages, nil
}

func revOf(dep config.Dependency) string {
	if dep.Tag != "" {
		return dep.Tag
	}
	return dep.Commit
}

func describe(source, rev string) string {
	if rev != "" {
		return source + "@" + rev
	}
	return source
}

// sourceOf is how a directory or git dependency is written in the lock: directories
// relative to the project.
func sourceOf(dep config.Dependency, base, projectDir string) string {
	if dep.Kind() == "git" {
		return "git:" + dep.Git
	}
	dir := filepath.Join(base, filepath.FromSlash(dep.Path))
	if relative, err := filepath.Rel(projectDir, dir); err == nil {
		dir = relative
	}
	return "path:" + filepath.ToSlash(dir)
}

// fetchLocal gets a directory or git dependency. `commit` pins a git dependency to the
// commit a lock recorded.
func (r *Resolver) fetchLocal(dep config.Dependency, base, commit string) (*Package, error) {
	source := sourceOf(dep, base, r.ProjectDir)
	if dep.Kind() == "path" {
		dir := filepath.Join(base, filepath.FromSlash(dep.Path))
		pkg, err := r.load(dep.Name, dir)
		if err != nil {
			return nil, err
		}
		pkg.Version = pkg.Config.Project.Version
		pkg.Source = source
		return pkg, nil
	}
	rev := revOf(dep)
	dir, resolved, err := r.fetchGit(dep.Git, rev, commit)
	if err != nil {
		return nil, fmt.Errorf("dependency `%s`: %w", dep.Name, err)
	}
	pkg, err := r.load(dep.Name, dir)
	if err != nil {
		return nil, err
	}
	pkg.Version = pkg.Config.Project.Version
	if dep.Tag != "" && semver.IsValid(dep.Tag) && config.ValidVersion(strings.TrimPrefix(dep.Tag, "v")) {
		pkg.Version = strings.TrimPrefix(dep.Tag, "v")
	}
	pkg.Source, pkg.Rev, pkg.Commit = source, rev, resolved
	pkg.Hash, err = TreeHash(dir, pkg.Config.Compiler.Output)
	return pkg, err
}

// load reads a fetched package and checks that it is the package asked for.
func (r *Resolver) load(name, dir string) (*Package, error) {
	cfg, err := config.Load(dir)
	if err != nil {
		return nil, fmt.Errorf("dependency `%s`: %w", name, err)
	}
	if cfg.Project.Name != name {
		return nil, fmt.Errorf("dependency `%s` at %s is the package `%s`", name, dir, cfg.Project.Name)
	}
	if cfg.Output.Type != "Library" {
		return nil, fmt.Errorf("dependency `%s` is not a library: its lynx.yaml needs `Output: Type: Library`", name)
	}
	return &Package{Name: name, Dir: dir, Config: cfg}, nil
}

var unsafeName = regexp.MustCompile(`[^A-Za-z0-9._-]`)

// fetchGit clones a repository at a tag or commit into the package cache and returns the
// directory and the commit. Fetched trees have no `.git`, so their hash depends only on
// their files.
func (r *Resolver) fetchGit(url, rev, commit string) (string, string, error) {
	sum := sha256.Sum256([]byte(url))
	want := rev
	if commit != "" {
		want = commit
	}
	parent, err := r.Storage.Dir("packages", "git")
	if err != nil {
		return "", "", err
	}
	dir := filepath.Join(parent, hex.EncodeToString(sum[:6])+"-"+unsafeName.ReplaceAllString(want, "_"))
	if data, err := os.ReadFile(dir + ".commit"); err == nil {
		return dir, strings.TrimSpace(string(data)), nil
	}
	r.say("Fetching %s at %s", url, want)
	tmp, err := os.MkdirTemp(parent, "clone-")
	if err != nil {
		return "", "", err
	}
	defer os.RemoveAll(tmp)
	if err := git(parent, "clone", "--quiet", url, tmp); err != nil {
		return "", "", err
	}
	if err := git(tmp, "-c", "advice.detachedHead=false", "checkout", "--quiet", "--detach", want); err != nil {
		return "", "", fmt.Errorf("%s has no tag or commit %q: %w", url, want, err)
	}
	head, err := gitOutput(tmp, "rev-parse", "HEAD")
	if err != nil {
		return "", "", err
	}
	if err := os.RemoveAll(filepath.Join(tmp, ".git")); err != nil {
		return "", "", err
	}
	os.RemoveAll(dir)
	if err := os.Rename(tmp, dir); err != nil {
		return "", "", err
	}
	if err := os.WriteFile(dir+".commit", []byte(head+"\n"), 0o644); err != nil {
		return "", "", err
	}
	return dir, head, nil
}

func git(dir string, args ...string) error {
	_, err := gitOutput(dir, args...)
	return err
}

func gitOutput(dir string, args ...string) (string, error) {
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	var stdout, stderr bytes.Buffer
	cmd.Stdout, cmd.Stderr = &stdout, &stderr
	if err := cmd.Run(); err != nil {
		var missing *exec.Error
		if errors.As(err, &missing) {
			return "", errors.New("git dependencies need git, which is not on PATH")
		}
		return "", fmt.Errorf("git %s: %s", strings.Join(args, " "), strings.TrimSpace(stderr.String()))
	}
	return strings.TrimSpace(stdout.String()), nil
}

// fetchRegistry downloads a registry package into the package cache, once.
func (r *Resolver) fetchRegistry(name, version, hash string) (*Package, error) {
	parent, err := r.Storage.Dir("packages", "registry")
	if err != nil {
		return nil, err
	}
	dir := filepath.Join(parent, name+"@"+version)
	if _, err := os.Stat(dir); err != nil {
		index, err := r.index(name)
		if err != nil {
			return nil, err
		}
		release, ok := index.Release(version)
		if !ok {
			return nil, fmt.Errorf("the registry has no version %s of `%s`", version, name)
		}
		client, err := r.registry()
		if err != nil {
			return nil, err
		}
		r.say("Downloading %s %s", name, version)
		archive, err := client.Download(name, release)
		if err != nil {
			return nil, err
		}
		tmp, err := os.MkdirTemp(parent, "unpack-")
		if err != nil {
			return nil, err
		}
		if err := registry.Unpack(archive, tmp); err != nil {
			os.RemoveAll(tmp)
			return nil, fmt.Errorf("`%s` %s: %w", name, version, err)
		}
		if err := os.Rename(tmp, dir); err != nil {
			os.RemoveAll(tmp)
			return nil, err
		}
	}
	pkg, err := r.load(name, dir)
	if err != nil {
		return nil, err
	}
	pkg.Version, pkg.Source = version, "registry"
	pkg.Hash, err = TreeHash(dir, pkg.Config.Compiler.Output)
	if err != nil {
		return nil, err
	}
	if hash != "" && hash != pkg.Hash {
		return nil, integrity(name, dir)
	}
	return pkg, nil
}

func integrity(name, dir string) error {
	return fmt.Errorf("integrity check failed for `%s`: its files in %s do not match the hash in lynx.lock; delete that directory to download it again, or run `den update` if the change is intended", name, dir)
}

// fetchLocked fetches exactly the packages a lock records, and checks their hashes.
func (r *Resolver) fetchLocked(lock *Lock) ([]*Package, error) {
	packages := make([]*Package, 0, len(lock.Packages))
	for _, locked := range lock.Packages {
		var pkg *Package
		var err error
		switch {
		case locked.Source == "registry":
			pkg, err = r.fetchRegistry(locked.Name, locked.Version, locked.Hash)
		case strings.HasPrefix(locked.Source, "path:"):
			dep := config.Dependency{Name: locked.Name, Path: strings.TrimPrefix(locked.Source, "path:")}
			pkg, err = r.fetchLocal(dep, r.ProjectDir, "")
		case strings.HasPrefix(locked.Source, "git:"):
			dep := config.Dependency{Name: locked.Name, Git: strings.TrimPrefix(locked.Source, "git:"), Tag: locked.Rev}
			pkg, err = r.fetchLocal(dep, r.ProjectDir, locked.Commit)
			if err == nil && pkg.Hash != locked.Hash {
				err = integrity(locked.Name, pkg.Dir)
			}
		default:
			err = fmt.Errorf("lynx.lock: unknown source %q for `%s`", locked.Source, locked.Name)
		}
		if err != nil {
			return nil, err
		}
		packages = append(packages, pkg)
	}
	return packages, nil
}

// TreeHash is "sha256:..." of a directory's package files: each path and its content.
func TreeHash(dir, output string) (string, error) {
	files, err := registry.Files(dir, output)
	if err != nil {
		return "", err
	}
	hash := sha256.New()
	for _, name := range files {
		data, err := os.ReadFile(filepath.Join(dir, filepath.FromSlash(name)))
		if err != nil {
			return "", err
		}
		// Line endings vary with checkouts; the hash should not.
		data = bytes.ReplaceAll(data, []byte("\r\n"), []byte("\n"))
		fmt.Fprintf(hash, "%s\x00%d\x00", name, len(data))
		hash.Write(data)
	}
	return "sha256:" + hex.EncodeToString(hash.Sum(nil)), nil
}

// ===== lynx.lock ===========================================================================

// LockFile is the lock file's name. It belongs in source control.
const LockFile = "lynx.lock"

// Lock records the resolved packages, so every build uses the same ones.
type Lock struct {
	Version  int             `json:"version"`
	Packages []LockedPackage `json:"packages"`
}

type LockedPackage struct {
	Name    string `json:"name"`
	Version string `json:"version"`
	Source  string `json:"source"`
	Rev     string `json:"rev,omitempty"`
	Commit  string `json:"commit,omitempty"`
	Hash    string `json:"hash,omitempty"`
}

// NewLock describes resolved packages, sorted by name.
func NewLock(packages []*Package, projectDir string) *Lock {
	lock := &Lock{Version: 1, Packages: []LockedPackage{}}
	for _, pkg := range packages {
		hash := pkg.Hash
		if strings.HasPrefix(pkg.Source, "path:") {
			hash = "" // a local directory changes while you work on it
		}
		lock.Packages = append(lock.Packages, LockedPackage{
			Name: pkg.Name, Version: pkg.Version, Source: pkg.Source, Rev: pkg.Rev, Commit: pkg.Commit, Hash: hash,
		})
	}
	sort.Slice(lock.Packages, func(a, b int) bool { return lock.Packages[a].Name < lock.Packages[b].Name })
	return lock
}

// Encode gives the lock file's content: the same packages always give the same bytes.
func (l *Lock) Encode() []byte {
	data, err := json.MarshalIndent(l, "", "  ")
	if err != nil {
		panic(err)
	}
	return append(data, '\n')
}

// ReadLock reads a project's lock file; no file gives nil.
func ReadLock(projectDir string) (*Lock, error) {
	data, err := os.ReadFile(filepath.Join(projectDir, LockFile))
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var lock Lock
	if err := json.Unmarshal(data, &lock); err != nil || lock.Version != 1 {
		return nil, fmt.Errorf("%s is not a valid lock file; delete it to resolve the dependencies again", LockFile)
	}
	return &lock, nil
}

// Write saves the lock file, when its content changed.
func (l *Lock) Write(projectDir string) error {
	path := filepath.Join(projectDir, LockFile)
	data := l.Encode()
	if old, err := os.ReadFile(path); err == nil && bytes.Equal(old, data) {
		return nil
	}
	return os.WriteFile(path, data, 0o644)
}

// Fits reports whether the lock still satisfies lynx.yaml: every dependency is there,
// from the same source, at a version at least the one asked for.
func (l *Lock) Fits(root *config.Config, projectDir string) bool {
	locked := map[string]LockedPackage{}
	for _, p := range l.Packages {
		locked[p.Name] = p
	}
	for _, dep := range root.Dependencies {
		p, ok := locked[dep.Name]
		if !ok {
			return false
		}
		switch dep.Kind() {
		case "registry":
			if p.Source != "registry" || semver.Compare("v"+p.Version, "v"+dep.Version) < 0 {
				return false
			}
		default:
			if p.Source != sourceOf(dep, projectDir, projectDir) || p.Rev != revOf(dep) {
				return false
			}
		}
	}
	return true
}
