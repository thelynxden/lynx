# Benchmarks

CPU-bound programs that compare the LLVM backend with the C backend in release builds
(docs/TASKS.md T18.5). Run them with:

```sh
cargo xtask bench
```

Each program is built with `lynxc build --release --backend c` and `--backend llvm`, run
several times, and timed by its fastest run. The two builds must print the same output,
and the LLVM build may not be more than 25% slower than the C build on any program.
