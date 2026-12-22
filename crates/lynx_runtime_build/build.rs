//! 1. Compiles the runtime with the host C compiler and all warnings enabled as errors, so a
//!    runtime that does not compile cleanly fails `cargo build` on every platform (T5.3). The
//!    library is not linked into the Rust crates.
//! 2. Embeds the garbage collector's sources (runtime/bdwgc, a git submodule) for the
//!    driver, with a hash of everything embedded that names the driver's runtime cache.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime");
    println!("cargo:rerun-if-changed={}", runtime.display());
    let bdwgc = runtime.join("bdwgc");
    assert!(
        bdwgc.join("extra/gc.c").exists(),
        "runtime/bdwgc is missing: run `git submodule update --init`"
    );

    let mut build = cc::Build::new();
    build
        .file(runtime.join("src/lynx_runtime.c"))
        .include(runtime.join("include"))
        .include(bdwgc.join("include"))
        .warnings(true)
        .extra_warnings(true)
        .warnings_into_errors(true)
        .cargo_metadata(false);
    if build.get_compiler().is_like_msvc() {
        build.flag("/std:c11");
    } else {
        build.flag("-std=c11");
    }
    build.compile("lynx_runtime");
    // The same with the LLVM backend's zero-cost exceptions (T18.4) and collector (T23.3).
    build.define("LYNX_UNWIND", None);
    build.define("LYNX_GC", None);
    build.compile("lynx_runtime_unwind");

    // The collector is built from `extra/gc.c`, which includes the other sources.
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(&bdwgc).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "c" || e == "h") {
            files.push(path);
        }
    }
    collect(&bdwgc.join("include"), &mut files);
    files.push(bdwgc.join("extra/gc.c"));
    files.sort();

    let mut hash = Fnv::default();
    for text in [
        std::fs::read(runtime.join("include/lynx.h")).unwrap(),
        std::fs::read(runtime.join("src/lynx_runtime.c")).unwrap(),
        std::fs::read(runtime.join("src/lynx_gc.c")).unwrap(),
        std::fs::read(runtime.join("msvc/atomic_ops.h")).unwrap(),
    ] {
        hash.write(&text);
    }
    let mut table = String::from(
        "/// Every file of the garbage collector the driver compiles.\npub static BDWGC_FILES: &[(&str, &[u8])] = &[\n",
    );
    for file in &files {
        let relative = file
            .strip_prefix(&bdwgc)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        hash.write(relative.as_bytes());
        hash.write(&std::fs::read(file).unwrap());
        writeln!(
            table,
            "    ({relative:?}, include_bytes!({:?})),",
            file.display().to_string()
        )
        .unwrap();
    }
    table.push_str("];\n");
    writeln!(
        table,
        "/// Changes whenever the runtime or the collector changes.\npub const RUNTIME_HASH: &str = \"{:016x}\";",
        hash.0
    )
    .unwrap();
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("bdwgc.rs");
    std::fs::write(out, table).unwrap();
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, files);
        } else if path.extension().is_some_and(|e| e == "h") {
            files.push(path);
        }
    }
}

/// FNV-1a: a stable hash that needs no dependency.
struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
}
