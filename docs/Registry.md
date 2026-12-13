# Lynx — Package registry protocol

**Status:** Draft 0.1 (TASKS T17.15)  
**Design:** [Architecture.md](Architecture.md) §2.2 · **Client:** `den/internal/registry`

A registry is where Den finds and publishes packages. It is a tree of static files, so any web server, object store, or plain directory can host one. Den needs no registry-specific server code to read from one.

## 1. Choosing a registry

Den uses the registry named by the `LYNX_REGISTRY` environment variable:

| Value | Registry |
|---|---|
| `https://packages.example.org/lynx` | Files served over HTTPS (`http://` works too, for local testing) |
| `file:///srv/lynx-registry` or `file://C:/lynx-registry` | A directory on this machine: an offline mirror, a shared drive, or a test fixture |

There is no default registry yet. A project whose dependencies all come from directories or git (Specification §24.1) needs no registry. Commands that need one fail with a message that names `LYNX_REGISTRY`.

## 2. Layout

```text
<base>/
├── sqlite/
│   ├── index.json
│   ├── 1.0.0.tar.gz
│   └── 1.1.0.tar.gz
└── json-schema/
    ├── index.json
    └── 0.3.2.tar.gz
```

- `<base>/<name>/index.json` lists every published version of a package.
- `<base>/<name>/<version>.tar.gz` is one version's archive.

Package names match `^[a-z][a-z0-9_-]*$`. Versions are semantic versions without a `v` (`1.2.0`, `2.0.0-beta.1`).

### 2.1 `index.json`

```json
{
  "name": "sqlite",
  "versions": [
    {
      "version": "1.0.0",
      "sha256": "9f2c…",
      "dependencies": [{ "name": "strings-extra", "version": "0.2.0" }]
    }
  ]
}
```

- `sha256` is the hexadecimal SHA-256 of the archive's bytes. Den checks every download against it.
- `dependencies` are the version's registry dependencies, as minimum versions. They repeat what the archive's `lynx.yaml` says, so Den can resolve a whole dependency graph from indexes alone, before downloading anything.
- Versions are listed oldest first. Clients must not rely on the order.

### 2.2 Archives

An archive is a gzip-compressed tar of the package directory:

- It holds regular files only, with `/`-separated relative paths, sorted by name.
- It leaves out `.git/`, `.lynx/`, and the package's build output directory (`Compiler.Output`).
- Entries have mode `0644` and no times, owners, or other metadata, so the same files always give the same bytes and the same hash.
- `lynx.yaml` is at the root, with `Output: Type: Library`.

Den refuses archive entries with absolute paths, `..`, drive letters, or backslashes.

## 3. Reading

A client reads with plain `GET` requests:

1. `GET <base>/<name>/index.json`: `200` with the index, or `404` when the registry has no such package.
2. `GET <base>/<name>/<version>.tar.gz`: `200` with the archive.

Den resolves versions with minimal version selection over the indexes (TASKS T17.11), downloads each selected archive once into `<storage>/packages/registry/<name>@<version>/`, and records in `lynx.lock` a SHA-256 tree hash of its unpacked files. Every later build checks the unpacked files against that hash, so a package changed on disk is caught.

## 4. Publishing

`den publish` packs the current library and uploads it:

```http
PUT <base>/<name>/<version>.tar.gz
Authorization: Bearer <LYNX_REGISTRY_TOKEN>
Content-Type: application/gzip

<archive bytes>
```

The server:

- Checks the token, answering `401` or `403` when it is missing or not allowed to publish this name.
- Answers `409 Conflict` when the version exists. Published versions never change; publish a new version instead.
- Reads `lynx.yaml` from the archive and checks that its `Project.Name` and `Project.Version` match the URL.
- Stores the archive and adds the version to `index.json`, with the archive's hash and the registry dependencies from `lynx.yaml`.
- Answers `201 Created`.

A published package may depend only on registry packages: Den refuses to publish one with directory or git dependencies, since those would not resolve on another machine.

For a `file://` registry, Den does the server's work itself: it writes the archive and updates `index.json` directly. No token is needed.

## 5. Security

- Integrity: archives are checked against the index's `sha256`, and unpacked packages against `lynx.lock` on every build.
- Transport: use `https://` for anything but local testing; the index hash only protects against corruption when the index itself is trusted.
- Tokens: read only from `LYNX_REGISTRY_TOKEN`, sent only with `PUT`, and never written to disk or logs by Den.

## 6. Open questions

- A default public registry, and who runs it.
- Signing of indexes and archives, so a compromised mirror cannot serve altered packages.
- Yanking versions, ownership transfer, and name squatting policy.
- Version ranges beyond minimums, if minimal version selection proves too strict.
