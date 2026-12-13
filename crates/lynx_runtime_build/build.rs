//! Compiles the runtime with the host C compiler and all warnings enabled as errors, so a
//! runtime that does not compile cleanly fails `cargo build` on every platform (T5.3).
//! The library is not linked into the Rust crates.

fn main() {
    println!("cargo:rerun-if-changed=../../runtime");
    let mut build = cc::Build::new();
    build
        .file("../../runtime/src/lynx_runtime.c")
        .include("../../runtime/include")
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
}
