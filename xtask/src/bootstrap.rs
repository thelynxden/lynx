//! `cargo xtask bootstrap` (T24.3): the Rust compiler builds stage 1 of the compiler written
//! in Lynx (compiler/src), stage 1 builds stage 2, and the two must produce identical IR and
//! C for the compiler's own source, in debug and release mode. Stage 2 then builds and runs a
//! program, and stage 3, built by stage 2, must be the same C again.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{repo_root, run};

pub fn bootstrap() -> Result<(), String> {
    let root = repo_root();
    let out = root.join("target/bootstrap");
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let exe = |name: &str| out.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));

    run(Command::new("cargo")
        .args(["build", "--release", "-p", "lynxc"])
        .current_dir(&root))?;
    let lynxc = root.join(format!(
        "target/release/lynxc{}",
        std::env::consts::EXE_SUFFIX
    ));
    let source = root.join("compiler/src/main.lynx");
    let envs = c_compiler(&lynxc, &out)?;

    println!("bootstrap: stage 1, built by the Rust compiler");
    run(Command::new(&lynxc)
        .arg("build")
        .arg("--release")
        .arg(&source)
        .arg("-o")
        .arg(exe("stage1"))
        .current_dir(&root))?;

    println!("bootstrap: stage 2, built by stage 1");
    run(lynx(&exe("stage1"), &root, &envs)
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(exe("stage2"))
        .arg("--release"))?;

    for release in [false, true] {
        let mode = if release { "release" } else { "debug" };
        println!("bootstrap: stages 1 and 2 lower the compiler ({mode})");
        let first = dump(
            &exe("stage1"),
            &root,
            &envs,
            &source,
            release,
            &out,
            "stage1",
        )?;
        let second = dump(
            &exe("stage2"),
            &root,
            &envs,
            &source,
            release,
            &out,
            "stage2",
        )?;
        same(&first, &second, &format!("stages 1 and 2 ({mode})"))?;
    }

    println!("bootstrap: stage 3, built by stage 2");
    run(lynx(&exe("stage2"), &root, &envs)
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(exe("stage3"))
        .arg("--release"))?;
    let second = dump(&exe("stage2"), &root, &envs, &source, true, &out, "stage2")?;
    let third = dump(&exe("stage3"), &root, &envs, &source, true, &out, "stage3")?;
    same(&second, &third, "stages 2 and 3 (release)")?;

    println!("bootstrap: stage 2 builds and runs a program");
    let hello = root.join("docs/examples/01-hello-world.lynx");
    let output = lynx(&exe("stage2"), &root, &envs)
        .arg("run")
        .arg(&hello)
        .output()
        .map_err(|e| format!("cannot start stage 2: {e}"))?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err(format!(
            "stage 2 could not run {}: {}\n{}",
            hello.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    print!("{}", String::from_utf8_lossy(&output.stdout));
    println!("bootstrap: stages 1, 2 and 3 agree");
    Ok(())
}

/// The host C compiler as the Rust compiler finds it, as environment variables for the
/// compiler written in Lynx.
fn c_compiler(lynxc: &Path, out: &Path) -> Result<Vec<(String, String)>, String> {
    let output = Command::new(lynxc)
        .arg("c-compiler")
        .output()
        .map_err(|e| format!("cannot start {}: {e}", lynxc.display()))?;
    if !output.status.success() {
        return Err(format!(
            "no C compiler: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let mut envs: Vec<(String, String)> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    envs.push((
        "LYNX_CACHE_DIR".to_string(),
        out.join("cache").to_string_lossy().into_owned(),
    ));
    Ok(envs)
}

/// A command running a stage of the compiler written in Lynx from the repository root, so it
/// finds `stdlib` and `runtime`.
fn lynx(stage: &Path, root: &Path, envs: &[(String, String)]) -> Command {
    let mut command = Command::new(stage);
    command
        .current_dir(root)
        .env("LYNX_STDLIB", root.join("stdlib"))
        .env("LYNX_RUNTIME", root.join("runtime"))
        .envs(envs.iter().map(|(k, v)| (k, v)));
    command
}

/// The IR and C a stage produces for `source`, written to files named after the stage.
fn dump(
    stage: &Path,
    root: &Path,
    envs: &[(String, String)],
    source: &Path,
    release: bool,
    out: &Path,
    name: &str,
) -> Result<(PathBuf, PathBuf), String> {
    let suffix = if release { "release" } else { "debug" };
    let ir = out.join(format!("{name}-{suffix}.ir"));
    let c = out.join(format!("{name}-{suffix}.c"));
    let mut command = lynx(stage, root, envs);
    command.arg("dump-ir").arg(source).arg("--c-to").arg(&c);
    if release {
        command.arg("--release");
    }
    let output = command
        .output()
        .map_err(|e| format!("cannot start {}: {e}", stage.display()))?;
    if !output.status.success() {
        return Err(format!(
            "{name} could not lower the compiler: {}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    std::fs::write(&ir, &output.stdout).map_err(|e| format!("{}: {e}", ir.display()))?;
    Ok((ir, c))
}

fn same(a: &(PathBuf, PathBuf), b: &(PathBuf, PathBuf), what: &str) -> Result<(), String> {
    for (x, y) in [(&a.0, &b.0), (&a.1, &b.1)] {
        let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
        if read(x)? != read(y)? {
            return Err(format!(
                "{what} differ: {} and {}",
                x.display(),
                y.display()
            ));
        }
    }
    Ok(())
}
