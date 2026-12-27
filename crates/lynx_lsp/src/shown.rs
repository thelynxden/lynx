//! Where Referenceable Lynx files are: which sources they are for, and how they are written.

use std::path::{Component, Path, PathBuf};

use lynx_syntax::Reference;

/// A Referenceable Lynx file, and the source it shows.
#[derive(Debug)]
pub struct Shown {
    /// The file.
    pub path: PathBuf,
    /// The file it was made from, and that file's text.
    pub source: PathBuf,
    pub text: String,
    pub reference: Reference,
}

/// Where the Referenceable Lynx of a source goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// What programs import the module as.
    pub name: String,
    /// Relative to the directory of all of them.
    pub file: PathBuf,
}

/// The directory of Referenceable Lynx files: in Den's own cache.
pub fn directory() -> PathBuf {
    let home = std::env::var_os("LYNX_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let user = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
            Some(PathBuf::from(std::env::var_os(user)?).join(".lynx"))
        });
    home.unwrap_or_else(std::env::temp_dir)
        .join("cache")
        .join("reference")
}

/// For a file of a package that Den downloaded: the kind of source (`registry` or `git`),
/// the package's directory name, and the file in it.
pub fn downloaded_package(path: &Path) -> Option<(String, String, PathBuf)> {
    let parts: Vec<Component> = path.components().collect();
    let text = |index: usize| parts.get(index).map(|c| c.as_os_str().to_string_lossy());
    // `<storage>/packages/registry/text@0.1.0/src/main.lynx` (Architecture §7)
    let at = (0..parts.len()).rev().find(|&index| {
        text(index).as_deref() == Some("packages")
            && matches!(text(index + 1).as_deref(), Some("registry" | "git"))
            && index + 2 < parts.len()
    })?;
    // The user's own folder can be called `packages/registry`; Den's says what it is.
    let storage: PathBuf = parts[..at].iter().collect();
    let is_storage = storage.join("cache").is_dir()
        || storage.join("metadata").is_dir()
        || storage.file_name().is_some_and(|name| name == ".lynx");
    is_storage.then(|| {
        (
            text(at + 1).unwrap_or_default().into_owned(),
            text(at + 2).unwrap_or_default().into_owned(),
            parts[at + 3..].iter().collect(),
        )
    })
}

/// Where the Referenceable Lynx of `source`, a canonical path, goes. `None` for files that
/// are the user's own: those in the `folders` the editor has open, apart from the packages
/// Den keeps there, and any other file that is not a package's or the standard library's.
pub fn place(source: &Path, folders: &[PathBuf]) -> Option<Place> {
    if let Some((kind, package, file)) = downloaded_package(source) {
        let name = package.split('@').next().unwrap_or(&package).to_string();
        let file = file.strip_prefix("src").unwrap_or(&file).to_path_buf();
        let is_entry = file == Path::new("main.lynx");
        return Some(Place {
            file: Path::new(&kind).join(&package).join(if is_entry {
                PathBuf::from(format!("{name}{}", lynx_syntax::REFERENCE_SUFFIX))
            } else {
                // Beside the entry's, which could have the same name.
                Path::new("modules").join(renamed(&file)?)
            }),
            name: if is_entry {
                name
            } else {
                format!("{name}/{}", file.to_string_lossy().replace('\\', "/"))
            },
        });
    }
    if folders.iter().any(|folder| source.starts_with(folder)) {
        return None;
    }
    let library = lynx_driver::canonical(&lynx_driver::stdlib_dir());
    let file = source.strip_prefix(&library).ok()?;
    let stem = file.file_stem()?.to_string_lossy();
    Some(Place {
        name: format!("lynx:{stem}"),
        file: Path::new("lynx").join(renamed(file)?),
    })
}

/// `a/b.lynx` as `a/b.r.lynx`.
fn renamed(file: &Path) -> Option<PathBuf> {
    let stem = file.file_stem()?.to_string_lossy();
    Some(file.with_file_name(format!("{stem}{}", lynx_syntax::REFERENCE_SUFFIX)))
}

/// Writes a Referenceable Lynx file, unless it is there as it should be, and next to it
/// where its source is, for a later server.
pub fn write(
    directory: &Path,
    place: &Place,
    source: &Path,
    text: &str,
    reference: Reference,
) -> Option<Shown> {
    let path = directory.join(&place.file);
    let same = std::fs::read_to_string(&path).is_ok_and(|old| old == reference.text);
    if !same {
        std::fs::create_dir_all(path.parent()?).ok()?;
        // Another program may be reading it, so it is replaced in one step. It is read-only,
        // so that editors do not offer to change it.
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&temporary, &reference.text).ok()?;
        read_only(&path, false);
        std::fs::rename(&temporary, &path).ok()?;
        read_only(&path, true);
    }
    let note = origin_note(&path);
    let origin = source.to_string_lossy();
    if std::fs::read_to_string(&note).is_ok_and(|old| old == origin) {
        // It is there.
    } else {
        std::fs::write(&note, origin.as_bytes()).ok()?;
    }
    Some(Shown {
        path,
        source: source.to_path_buf(),
        text: text.to_string(),
        reference,
    })
}

fn read_only(path: &Path, on: bool) {
    if let Ok(metadata) = std::fs::metadata(path) {
        let mut permissions = metadata.permissions();
        // Only this user could write it before, and only this user can again.
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(on);
        let _ = std::fs::set_permissions(path, permissions);
    }
}

fn origin_note(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".source");
    path.with_file_name(name)
}

/// The source of a Referenceable Lynx file that an earlier server wrote.
pub fn source_of(path: &Path) -> Option<PathBuf> {
    let source = PathBuf::from(std::fs::read_to_string(origin_note(path)).ok()?);
    source.is_file().then_some(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_of_packages() {
        let at = |path: &str| place(Path::new(path), &[PathBuf::from("/work")]);
        let entry = at("/home/ada/.lynx/packages/registry/text@0.1.0/src/main.lynx").unwrap();
        assert_eq!(entry.name, "text");
        assert_eq!(entry.file, Path::new("registry/text@0.1.0/text.r.lynx"));
        let other = at("/home/ada/.lynx/packages/registry/text@0.1.0/src/parts/a.lynx").unwrap();
        assert_eq!(other.name, "text/parts/a.lynx");
        assert_eq!(
            other.file,
            Path::new("registry/text@0.1.0/modules/parts/a.r.lynx")
        );
        // A project's own storage is inside the folder that is open.
        assert!(at("/work/app/.lynx/packages/git/x-1/src/main.lynx").is_some());
        // The user's files, also when their folders have these names.
        assert_eq!(at("/work/app/src/main.lynx"), None);
        assert_eq!(at("/other/packages/registry/mine/src/main.lynx"), None);
    }
}
