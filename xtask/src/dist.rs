//! `cargo xtask dist` (docs/TASKS.md T21.1, T21.2): builds the toolchain in release mode
//! and stages it in the layout of Architecture §10, then archives it.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{repo_root, run};

/// The version of every part of the toolchain: the workspace's.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The files every staged toolchain has, relative to its directory.
pub fn expected_files(windows: bool) -> Vec<String> {
    let exe = if windows { ".exe" } else { "" };
    let mut files = vec![
        format!("bin/lynxc{exe}"),
        format!("bin/den{exe}"),
        format!("bin/lynx-lsp{exe}"),
        format!("bin/lynxup{exe}"),
    ];
    for module in stdlib_modules() {
        files.push(format!("lib/stdlib/{module}"));
    }
    for doc in DOCS {
        files.push(format!("share/doc/lynx/{doc}"));
    }
    if !windows {
        files.push("install.sh".to_string());
    }
    files
}

const DOCS: [&str; 3] = ["README.md", "LICENSE-MIT", "LICENSE-APACHE"];

fn stdlib_modules() -> Vec<String> {
    let mut modules: Vec<String> = fs::read_dir(repo_root().join("stdlib"))
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".lynx"))
                .collect()
        })
        .unwrap_or_default();
    modules.sort();
    modules
}

/// The Rust target triple of this machine.
fn host_triple() -> Result<String, String> {
    let output = Command::new("rustc")
        .arg("-vV")
        .output()
        .map_err(|e| format!("cannot run rustc: {e}"))?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("host: ").map(str::to_string))
        .ok_or_else(|| "rustc -vV printed no host".to_string())
}

/// `cargo xtask dist [--out DIR]`: stages `lynx-<version>-<target>` in `DIR` (default
/// `dist/`), checks it, and archives it next to it.
pub fn dist(args: &[String]) -> Result<(), String> {
    let root = repo_root();
    let mut out = root.join("dist");
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            // Absolute: Go builds Den from den/, so a relative path would land there.
            "--out" => {
                let dir = args.next().ok_or("--out needs a directory")?;
                out = env::current_dir().map_err(|e| e.to_string())?.join(dir);
            }
            other => return Err(format!("unknown option `{other}` for dist")),
        }
    }
    let triple = host_triple()?;
    let windows = triple.contains("windows");
    let exe = if windows { ".exe" } else { "" };
    let name = format!("lynx-{VERSION}-{triple}");
    let stage = out.join(&name);
    if stage.exists() {
        fs::remove_dir_all(&stage).map_err(|e| format!("cannot clear {}: {e}", stage.display()))?;
    }
    for dir in ["bin", "lib/stdlib", "share/doc/lynx"] {
        fs::create_dir_all(stage.join(dir)).map_err(|e| e.to_string())?;
    }

    run(Command::new("cargo")
        .args([
            "build",
            "--release",
            "--locked",
            "-p",
            "lynxc",
            "-p",
            "lynx_lsp",
        ])
        .current_dir(&root))?;
    for tool in ["lynxc", "lynx-lsp"] {
        copy(
            &root.join("target/release").join(format!("{tool}{exe}")),
            &stage.join("bin").join(format!("{tool}{exe}")),
        )?;
    }
    // Built without cgo, so they run on any system of their OS and architecture.
    for tool in ["den", "lynxup"] {
        run(Command::new("go")
            .args([
                "build",
                "-trimpath",
                // The release container's checkout belongs to another user, so git refuses it.
                "-buildvcs=false",
                "-ldflags",
                &format!("-s -w -X main.version={VERSION}"),
                "-o",
            ])
            .arg(stage.join("bin").join(format!("{tool}{exe}")))
            .arg(format!("./cmd/{tool}"))
            .env("CGO_ENABLED", "0")
            .current_dir(root.join("den")))?;
    }
    for module in stdlib_modules() {
        copy(
            &root.join("stdlib").join(&module),
            &stage.join("lib/stdlib").join(&module),
        )?;
    }
    for doc in DOCS {
        copy(&root.join(doc), &stage.join("share/doc/lynx").join(doc))?;
    }
    if windows {
        copy_msvc_runtime(&stage.join("bin"))?;
    } else {
        // The .tar.gz archive installs itself (T21.5).
        copy(
            &root.join("installers/unix/install.sh"),
            &stage.join("install.sh"),
        )?;
    }

    for tool in ["lynxc", "den", "lynx-lsp", "lynxup"] {
        sign(&stage.join("bin").join(format!("{tool}{exe}")))?;
    }

    check(&stage, windows)?;
    let archive = archive(&out, &name, windows)?;
    println!("staged {}\narchived {}", stage.display(), archive.display());
    Ok(())
}

/// lynxc links the Visual C++ runtime as DLLs (LLVM is built that way), which a machine
/// without Visual Studio may lack; they are deployed next to it, as Microsoft allows.
fn copy_msvc_runtime(bin: &Path) -> Result<(), String> {
    let Some(redist) = env::var_os("VCToolsRedistDir") else {
        eprintln!(
            "xtask: warning: VCToolsRedistDir is not set (run from a Visual Studio developer \
             shell), so the Visual C++ runtime DLLs are not staged"
        );
        return Ok(());
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let crt = fs::read_dir(Path::new(&redist).join(arch))
        .map_err(|e| format!("cannot read the Visual C++ redistributables: {e}"))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(".CRT"))
        })
        .ok_or("no Visual C++ CRT redistributable directory")?;
    for dll in ["vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll"] {
        let source = crt.join(dll);
        if source.is_file() {
            copy(&source, &bin.join(dll))?;
        }
    }
    Ok(())
}

/// Runs `LYNX_SIGN_COMMAND`, when set, with the executable's path appended (T21.6): for
/// example `signtool sign /fd SHA256 ...` on Windows or `codesign --sign ...` on macOS.
fn sign(executable: &Path) -> Result<(), String> {
    let Ok(command) = env::var("LYNX_SIGN_COMMAND") else {
        return Ok(());
    };
    let path = executable.display().to_string();
    if cfg!(windows) {
        run(Command::new("cmd")
            .arg("/C")
            .arg(format!("{command} \"{path}\"")))
    } else {
        run(Command::new("sh")
            .args(["-c", &format!("{command} \"$1\""), "sign"])
            .arg(&path))
    }
}

/// Checks the staged toolchain: every expected file exists, and both tools report the
/// workspace's version (T21.2).
pub fn check(stage: &Path, windows: bool) -> Result<(), String> {
    let missing: Vec<String> = expected_files(windows)
        .into_iter()
        .filter(|file| !stage.join(file).is_file())
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "missing from {}: {}",
            stage.display(),
            missing.join(", ")
        ));
    }
    let exe = if windows { ".exe" } else { "" };
    for (tool, expected) in [
        ("lynxc", format!("lynxc {VERSION}")),
        ("den", format!("den version {VERSION}")),
        ("lynx-lsp", format!("lynx-lsp {VERSION}")),
        ("lynxup", format!("lynxup version {VERSION}")),
    ] {
        let path = stage.join("bin").join(format!("{tool}{exe}"));
        let output = Command::new(&path)
            .arg("--version")
            .output()
            .map_err(|e| format!("cannot run {}: {e}", path.display()))?;
        let printed = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if printed != expected {
            return Err(format!(
                "`{tool} --version` printed {printed:?}, not {expected:?}"
            ));
        }
    }
    Ok(())
}

/// A `.zip` on Windows and a `.tar.gz` elsewhere, holding the staged directory.
fn archive(out: &Path, name: &str, windows: bool) -> Result<PathBuf, String> {
    let archive = out.join(if windows {
        format!("{name}.zip")
    } else {
        format!("{name}.tar.gz")
    });
    let _ = fs::remove_file(&archive);
    let flags = if windows { "-acf" } else { "-czf" };
    // bsdtar, which Windows ships as tar.exe, writes zip files from `-a` and the name.
    run(Command::new("tar")
        .args([flags, &archive.file_name().unwrap().to_string_lossy(), name])
        .current_dir(out))?;
    Ok(archive)
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    fs::copy(from, to)
        .map(|_| ())
        .map_err(|e| format!("cannot copy {} to {}: {e}", from.display(), to.display()))
}
