package lynxup

import (
	"archive/tar"
	"archive/zip"
	"compress/gzip"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"time"
)

// oldSuffix marks files that an update moved out of the way. Windows does not delete a
// program that runs, but it can be renamed.
const oldSuffix = ".lynxup-old"

// parts is what a toolchain's directory has. Anything else in it is the user's.
var parts = []string{"lib", "share"}

// rename tries for a few seconds: antivirus software keeps a new program open for a moment,
// and Windows does not rename it then.
func rename(from, to string) error {
	err := os.Rename(from, to)
	for tries := 0; err != nil && runtime.GOOS == "windows" && tries < 50; tries++ {
		time.Sleep(200 * time.Millisecond)
		err = os.Rename(from, to)
	}
	return err
}

// aside moves the toolchain's files out of the way: the programs one by one, because a
// directory with a running one cannot be moved. `restore` puts everything back.
func aside(root string) (restore func(), err error) {
	var moved []string
	restore = func() {
		for k := len(moved) - 1; k >= 0; k-- {
			old := moved[k]
			target := strings.TrimSuffix(old, oldSuffix)
			os.RemoveAll(target)
			_ = rename(old, target)
		}
	}
	move := func(path string) error {
		old := path + oldSuffix
		if err := os.RemoveAll(old); err != nil {
			// A program from an earlier update that still runs.
			return fmt.Errorf("%s is in use; close the programs that use Lynx, such as your editor, and try again", filepath.Base(path))
		}
		if err := rename(path, old); err != nil {
			return fmt.Errorf("%s is in use; close the programs that use Lynx, such as your editor, and try again (%w)", filepath.Base(path), err)
		}
		moved = append(moved, old)
		return nil
	}
	programs, err := os.ReadDir(filepath.Join(root, "bin"))
	if err != nil {
		return restore, err
	}
	for _, program := range programs {
		if strings.HasSuffix(program.Name(), oldSuffix) {
			continue
		}
		if err := move(filepath.Join(root, "bin", program.Name())); err != nil {
			return restore, err
		}
	}
	for _, part := range parts {
		path := filepath.Join(root, part)
		if _, err := os.Stat(path); errors.Is(err, os.ErrNotExist) {
			continue
		}
		if err := move(path); err != nil {
			return restore, err
		}
	}
	return restore, nil
}

// cleanUp deletes what updates moved aside, unless it still runs.
func (i *Installation) cleanUp() {
	for _, pattern := range []string{filepath.Join(i.Root, "bin", "*"+oldSuffix), filepath.Join(i.Root, "*"+oldSuffix)} {
		old, _ := filepath.Glob(pattern)
		for _, path := range old {
			_ = os.RemoveAll(path)
		}
	}
}

// replace puts the toolchain in `source` in the place of the one in `root`. When that fails,
// the old one is back.
func replace(root, source string) error {
	restore, err := aside(root)
	if err != nil {
		restore()
		return err
	}
	if err := copyTree(source, root); err != nil {
		restore()
		return err
	}
	(&Installation{Root: root}).cleanUp()
	return nil
}

func copyTree(source, target string) error {
	return filepath.WalkDir(source, func(path string, entry fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		relative, err := filepath.Rel(source, path)
		if err != nil {
			return err
		}
		to := filepath.Join(target, relative)
		if entry.IsDir() {
			return os.MkdirAll(to, 0o755)
		}
		info, err := entry.Info()
		if err != nil {
			return err
		}
		from, err := os.Open(path)
		if err != nil {
			return err
		}
		defer from.Close()
		return writeFile(to, from, info.Mode())
	})
}

func writeFile(path string, from io.Reader, mode fs.FileMode) error {
	permissions := fs.FileMode(0o644)
	if mode&0o111 != 0 {
		permissions = 0o755
	}
	file, err := os.OpenFile(path, os.O_CREATE|os.O_TRUNC|os.O_WRONLY, permissions)
	if err != nil {
		return err
	}
	_, err = io.Copy(file, from)
	return errors.Join(err, file.Close())
}

// unpack writes the files of a release's .zip or .tar.gz into `dir`.
func unpack(archive, dir string) error {
	place := func(name string) (string, error) {
		local := filepath.FromSlash(name)
		if !filepath.IsLocal(local) {
			return "", fmt.Errorf("the archive has a file outside its directory: %q", name)
		}
		path := filepath.Join(dir, local)
		return path, os.MkdirAll(filepath.Dir(path), 0o755)
	}
	if strings.HasSuffix(archive, ".zip") {
		reader, err := zip.OpenReader(archive)
		if err != nil {
			return err
		}
		defer reader.Close()
		for _, file := range reader.File {
			if file.FileInfo().IsDir() {
				continue
			}
			path, err := place(file.Name)
			if err != nil {
				return err
			}
			content, err := file.Open()
			if err != nil {
				return err
			}
			err = writeFile(path, content, file.Mode())
			if err := errors.Join(err, content.Close()); err != nil {
				return err
			}
		}
		return nil
	}
	file, err := os.Open(archive)
	if err != nil {
		return err
	}
	defer file.Close()
	unzipped, err := gzip.NewReader(file)
	if err != nil {
		return err
	}
	reader := tar.NewReader(unzipped)
	for {
		header, err := reader.Next()
		if err == io.EOF {
			return nil
		}
		if err != nil {
			return err
		}
		switch header.Typeflag {
		case tar.TypeDir, tar.TypeXGlobalHeader:
			continue
		case tar.TypeReg:
		default:
			return fmt.Errorf("the archive has something that is not a file: %q", header.Name)
		}
		path, err := place(header.Name)
		if err != nil {
			return err
		}
		if err := writeFile(path, reader, header.FileInfo().Mode()); err != nil {
			return err
		}
	}
}
