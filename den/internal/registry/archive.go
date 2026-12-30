package registry

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"slices"
	"sort"
	"strings"
)

// Skipped reports whether a path (relative, with `/`) stays out of archives and package
// hashes: version control, Den's storage, and build output.
func Skipped(relative string, output string) bool {
	first := strings.SplitN(relative, "/", 2)[0]
	output = strings.Trim(filepath.ToSlash(output), "/")
	return first == ".git" || first == ".lynx" || (output != "" && (relative == output || strings.HasPrefix(relative, output+"/")))
}

// Files lists the files of a package directory, relative and with `/`, sorted.
func Files(dir string, output string) ([]string, error) {
	var files []string
	err := filepath.WalkDir(dir, func(p string, entry fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		relative, _ := filepath.Rel(dir, p)
		relative = filepath.ToSlash(relative)
		if relative == "." {
			return nil
		}
		if Skipped(relative, output) {
			if entry.IsDir() {
				return filepath.SkipDir
			}
			return nil
		}
		if entry.Type().IsRegular() {
			files = append(files, relative)
		}
		return nil
	})
	sort.Strings(files)
	return files, err
}

// Pack makes a gzip-compressed tar archive of a package directory. The same files give
// the same bytes: entries are sorted and carry no times, owners, or permissions. Files in
// `replaced` have this content instead, and are left out when it is nil.
func Pack(dir string, output string, replaced map[string][]byte) ([]byte, error) {
	files, err := Files(dir, output)
	if err != nil {
		return nil, err
	}
	files = slices.DeleteFunc(files, func(name string) bool { _, ok := replaced[name]; return ok })
	for name, content := range replaced {
		if content != nil {
			files = append(files, name)
		}
	}
	sort.Strings(files)
	var buffer bytes.Buffer
	zipped, _ := gzip.NewWriterLevel(&buffer, gzip.BestCompression)
	archive := tar.NewWriter(zipped)
	for _, name := range files {
		data, ok := replaced[name]
		if !ok {
			if data, err = os.ReadFile(filepath.Join(dir, filepath.FromSlash(name))); err != nil {
				return nil, err
			}
		}
		header := &tar.Header{Name: name, Mode: 0o644, Size: int64(len(data)), Typeflag: tar.TypeReg, Format: tar.FormatPAX}
		if err := archive.WriteHeader(header); err != nil {
			return nil, err
		}
		if _, err := archive.Write(data); err != nil {
			return nil, err
		}
	}
	if err := archive.Close(); err != nil {
		return nil, err
	}
	if err := zipped.Close(); err != nil {
		return nil, err
	}
	return buffer.Bytes(), nil
}

// Unpack extracts an archive made by Pack into `dest`, refusing entries that would land
// outside it.
func Unpack(data []byte, dest string) error {
	zipped, err := gzip.NewReader(bytes.NewReader(data))
	if err != nil {
		return fmt.Errorf("not a package archive: %w", err)
	}
	archive := tar.NewReader(zipped)
	for {
		header, err := archive.Next()
		if err == io.EOF {
			return nil
		}
		if err != nil {
			return fmt.Errorf("broken package archive: %w", err)
		}
		if header.Typeflag != tar.TypeReg {
			continue
		}
		name := path.Clean(header.Name)
		if path.IsAbs(name) || name == ".." || strings.HasPrefix(name, "../") || strings.Contains(name, ":") || strings.Contains(name, "\\") {
			return fmt.Errorf("package archive entry %q is outside the package", header.Name)
		}
		target := filepath.Join(dest, filepath.FromSlash(name))
		if err := os.MkdirAll(filepath.Dir(target), 0o755); err != nil {
			return err
		}
		content, err := io.ReadAll(io.LimitReader(archive, 1<<30))
		if err != nil {
			return err
		}
		if err := os.WriteFile(target, content, 0o644); err != nil {
			return err
		}
	}
}
