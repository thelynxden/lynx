# Security

## Report a vulnerability

Please don't open a public issue. [Report it privately](https://github.com/thelynxden/lynx/security/advisories/new) instead; only the maintainers can see it.

Tell us what an attacker could do, the steps or the code that shows it, and the output of `lynxc --version`. We will answer as soon as we can, keep you up to date while we fix it, and credit you in the release notes unless you prefer otherwise.

## Supported versions

Lynx is young, so only the newest release gets fixes. `lynxup update` installs it.

## What counts

- The compiler, the runtime, or the garbage collector corrupting memory in a program without `native` code
- Den running code it should not, writing outside its folders, or accepting a package whose checksum is wrong
- `lynxup` or an installer installing something that is not the release
- An annotation processor getting out of its sandbox: files, network, or environment
- [den.lynxlang.dev](https://den.lynxlang.dev), such as publishing a package you don't own

For a package that somebody published, report it to its author too. A program that is unsafe because of what it does, such as running input as a command, is not a problem in Lynx.

## Check a download

Every release has `SHA256SUMS`. Releases after 0.1.2 also carry a signed proof that this repository's workflow built them, which the [GitHub CLI](https://cli.github.com) checks:

```sh
gh attestation verify <file> -R thelynxden/lynx
```

The files are not signed for Windows and macOS yet.
