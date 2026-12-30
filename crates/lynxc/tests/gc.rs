//! T26.8, T26.9: the collector marks old objects while the program moves them around.
//! `tests/run/gc_concurrent.lynx` with more objects, so that marking takes long enough for
//! the program to get in its way. A lost object breaks the program's own count, and
//! `LYNX_GC_VERIFY` stops the program at the end of the cycle that lost it.

#![cfg(feature = "llvm")]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Builds a program for this test, in a directory of its own.
fn build(name: &str, source: &Path) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir
        .join("main")
        .with_extension(std::env::consts::EXE_EXTENSION);
    let built = Command::new(env!("CARGO_BIN_EXE_lynxc"))
        .args(["build", "--release", "--backend", "llvm", "-o"])
        .arg(&program)
        .arg(source)
        .status()
        .unwrap();
    assert!(built.success());
    program
}

fn tests() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/run")
}

/// On Windows, a program could stop forever as it ended: once in about 130 runs, when the
/// background paused the main thread just then.
#[test]
fn programs_end_while_the_collector_works() {
    let program = build("gc-exit", &tests().join("json.lynx"));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..125 {
                    let mut child = Command::new(&program)
                        .env("LYNX_GC_STRESS", "100")
                        .env("LYNX_GC_VERIFY", "1")
                        .stdout(Stdio::null())
                        .spawn()
                        .unwrap();
                    let start = Instant::now();
                    let status = loop {
                        if let Some(status) = child.try_wait().unwrap() {
                            break status;
                        }
                        if start.elapsed() > Duration::from_secs(60) {
                            child.kill().unwrap();
                            panic!("the program did not end");
                        }
                        std::thread::sleep(Duration::from_millis(2));
                    };
                    assert!(status.success(), "{status}");
                }
            });
        }
    });
}

#[test]
fn no_object_is_lost_while_the_background_marks() {
    let source = std::fs::read_to_string(tests().join("gc_concurrent.lynx")).unwrap();
    let larger = source.replace(", 5000)", ", 100000)");
    assert_ne!(source, larger, "the test program names its number of nodes");
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("gc_concurrent.lynx");
    std::fs::write(&file, larger).unwrap();
    let program = build("gc", &file);
    // With the full trace, and without it, which is when the timing is a program's own.
    for (stress, verify, threads) in [
        ("100000", "1", "1"),
        ("100000", "1", "4"),
        ("30000", "0", "4"),
        ("0", "0", "4"),
    ] {
        let output = Command::new(&program)
            .env("LYNX_GC_STRESS", stress)
            .env("LYNX_GC_VERIFY", verify)
            .env("LYNX_GC_THREADS", threads)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        let expected = "100000 nodes, sum 4999950000, wrong 0";
        assert!(
            output.status.success() && text.lines().filter(|l| *l == expected).count() == 4,
            "stress {stress}, verify {verify}, {threads} threads: {}\n{text}{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
