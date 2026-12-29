//! T26.8, T26.9: the collector marks old objects while the program moves them around.
//! `tests/run/gc_concurrent.lynx` with more objects, so that marking takes long enough for
//! the program to get in its way. A lost object breaks the program's own count, and
//! `LYNX_GC_VERIFY` stops the program at the end of the cycle that lost it.

#![cfg(feature = "llvm")]

use std::path::Path;
use std::process::Command;

#[test]
fn no_object_is_lost_while_the_background_marks() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let source = std::fs::read_to_string(root.join("tests/run/gc_concurrent.lynx")).unwrap();
    let larger = source.replace(", 5000)", ", 100000)");
    assert_ne!(source, larger, "the test program names its number of nodes");
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("gc");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.lynx");
    std::fs::write(&file, larger).unwrap();
    let program = dir
        .join("main")
        .with_extension(std::env::consts::EXE_EXTENSION);
    let built = Command::new(env!("CARGO_BIN_EXE_lynxc"))
        .args(["build", "--release", "--backend", "llvm", "-o"])
        .arg(&program)
        .arg(&file)
        .status()
        .unwrap();
    assert!(built.success());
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
