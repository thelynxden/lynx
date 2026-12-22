//! T18.6 and the VS Code debug runner: a native debugger stops at a breakpoint on a Lynx
//! source line of a debug build from the LLVM backend, and shows its variables. Uses
//! `lldb`, else `gdb` (not on Windows); skipped where neither is installed.

#![cfg(feature = "llvm")]

use std::path::Path;
use std::process::Command;

const PROGRAM: &str = "integer twice(integer n)
{
    integer doubled = n * 2;
    return doubled;
}

void main()
{
    integer count = 21;
    println(twice(count));
}
";

fn installed(tool: &str) -> bool {
    Command::new(tool)
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

#[test]
fn a_debugger_stops_on_a_lynx_line_and_shows_its_variables() {
    // gdb on Windows (MinGW's) cannot read the CodeView debug information of MSVC builds.
    let candidates: &[&str] = if cfg!(windows) {
        &["lldb"]
    } else {
        &["lldb", "gdb"]
    };
    let debugger = candidates.iter().copied().find(|tool| installed(tool));
    let Some(debugger) = debugger else {
        eprintln!("skipped: neither lldb nor gdb is installed");
        return;
    };
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("debugger");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.lynx");
    std::fs::write(&source, PROGRAM).unwrap();
    let exe = dir.join(if cfg!(windows) { "main.exe" } else { "main" });
    let build = Command::new(env!("CARGO_BIN_EXE_lynxc"))
        .args(["build", "--backend", "llvm"])
        .arg(&source)
        .arg("--output")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let output = match debugger {
        "lldb" => Command::new("lldb")
            .args(["--batch", "--no-lldbinit"])
            .args(["-o", "breakpoint set --file main.lynx --line 4"])
            .args(["-o", "run", "-o", "frame variable", "-o", "kill", "--"])
            .arg(&exe)
            .output(),
        _ => Command::new("gdb")
            .args(["-batch", "-nx"])
            .args(["-ex", "break main.lynx:4", "-ex", "run", "-ex", "info args"])
            .args(["-ex", "info locals", "-ex", "kill"])
            .arg(&exe)
            .output(),
    }
    .unwrap();
    let text = String::from_utf8_lossy(&output.stdout).to_string()
        + &String::from_utf8_lossy(&output.stderr);
    // Some machines do not let a debugger start programs (macOS without developer tools
    // access, containers without ptrace): that is the machine, not the debug information.
    let refused = [
        "process launch failed",
        "not permitted",
        "ptrace",
        "Could not attach",
    ];
    if let Some(reason) = refused.iter().find(|r| text.contains(*r)) {
        eprintln!("skipped: {debugger} cannot start programs here ({reason})");
        return;
    }
    assert!(
        text.contains("main.lynx:4"),
        "{debugger} did not stop at main.lynx:4:\n{text}"
    );
    assert!(
        text.contains("n = 21"),
        "{debugger} did not show `n`:\n{text}"
    );
    assert!(
        text.contains("doubled = 42"),
        "{debugger} did not show `doubled`:\n{text}"
    );
}
