# Benchmarks

Each directory is one benchmark: the program in Lynx (`main.lynx`) and the same program in
C (`main.c`), Rust (`main.rs`), Go (`main.go`), and Java (`Main.java`). Every version prints
the same single line, which the runner checks.

| Benchmark | Measures |
|---|---|
| `binarytrees` | Allocating and walking many small objects: the garbage collector |
| `collections` | The standard library's `List<integer>`: growing it and iterating |
| `fib` | Function calls and integer arithmetic |
| `mandelbrot` | Floating-point arithmetic |
| `maps` | The standard library's `Map<integer, integer>`: filling it and looking keys up |
| `objects` | Interface calls on short-lived objects |
| `oldheap` | A long-lived heap whose old objects keep getting new ones to point to |
| `sieve` | Array loads and stores in tight loops |
| `threads` | Four threads allocating small objects at the same time |

```sh
cargo xtask bench                          # Lynx with the C and the LLVM backend
cargo xtask bench --compare                # also C, Rust, Go, and Java, where installed
cargo xtask bench --compare --json out.json
cargo xtask bench --profile                # also where Lynx's time goes, and peak memory
cargo xtask bench collections maps         # only these benchmarks
```

Every program is built optimized (`lynxc build --release`, `cc -O2`, `rustc -C
opt-level=3`, `go build`, `javac`), run several times in turn, and timed by its fastest run,
process start included: Java's includes starting the JVM. The LLVM build may not be more
than 25% slower than the C build. CI runs the comparison on Linux for every commit and
keeps the timings as the job's summary and as an artifact named `bench-<commit>`.
