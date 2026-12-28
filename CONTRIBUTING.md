# Contributing to Lynx

Thanks for helping! Bug reports, small fixes, and better docs are all welcome.

- **Questions and ideas:** [Discussions](https://github.com/thelynxden/lynx/discussions), or [Discord](https://discord.lynxlang.dev) to chat
- **Bugs:** [open an issue](https://github.com/thelynxden/lynx/issues/new/choose) with code that shows the problem
- **Security problems:** [report them privately](SECURITY.md)

For a change to the language, or anything big, please start a discussion first. The language is described in [docs/Specification.md](docs/Specification.md), and what is planned in [docs/TASKS.md](docs/TASKS.md).

## Build it

You need Rust, Go, and a C compiler. [docs/CODE.md](docs/CODE.md) explains how to set up each system, with LLVM for release builds.

```sh
git clone --recursive https://github.com/thelynxden/lynx
cd lynx
cargo build -p lynxc --no-default-features   # with the C backend only, without LLVM
```

## Before you open a pull request

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cd den && go vet ./... && go test ./...
```

- Add a test that fails without your change. Programs in `tests/run` have an `.out` file with what they print, and those in `tests/errors` mark the errors they expect.
- When a snapshot changes, look at the difference before you accept it.
- When you change what the standard library offers, update its page in `docs/reference`.
- Keep a pull request to one thing. CI runs everything on Windows, macOS, and Linux.

You may use AI tools. Say so in the pull request, and only send code that you understand and have tested.

By contributing, you agree that your work is licensed under MIT and Apache 2.0, like the rest of Lynx.
