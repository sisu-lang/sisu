# Projects use `sisu.toml`, MVS, and capability guards

Status: proposed, 2026-12-30. Builds on
[ADR 0006](0006-values-correctness-simplicity-readability-performance.md),
[ADR 0015](0015-the-prelude-holds-only-what-almost-every-program-uses.md),
[ADR 0023](0023-generics-are-monomorphized-and-checked-at-the-definition.md),
[ADR 0026](0026-one-compiler-crate.md),
[ADR 0027](0027-what-sisu-is-for.md),
[ADR 0029](0029-parameters-are-borrowed-unless-consumed.md), and
[ADR 0031](0031-compiled-programs-allocate-with-mimalloc.md).
It also builds on
[ADR 0035](0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md),
[ADR 0045](0045-codegen-units-split-by-default.md),
[ADR 0055](0055-attributes.md),
[ADR 0057](0057-move-only-structs.md),
[ADR 0058](0058-tests-run-in-isolated-processes-with-compiler-coverage.md),
[ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md), and
[ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md).

Following [ADR 0035](0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md)
and [GLOSSARY.md](../../GLOSSARY.md), a *module* is one `.sisu` file and a
*package* is a folder of modules with `pkg.sisu`.
A *project* is a root folder with a `sisu.toml`.
Horizon 2 programs need third-party project dependencies, reproducible builds,
standalone scripts with dependencies, and supply-chain safety
([ADR 0027](0027-what-sisu-is-for.md)).
Because Sisu targets human and coding-agent teams, every dependency's authority
must stay explicit and auditable.
Builds also forbid hidden build-time code execution
([ADR 0006](0006-values-correctness-simplicity-readability-performance.md)).

## Decision

1. **One `sisu` binary with four disjoint input modes.**
   `sisu` adds a `project` resolver stage inside `crates/sisuc` ahead of
   Milestone 11's module loader ([ADR 0026](0026-one-compiler-crate.md)).
   Every existing command (`build`, `run`, `check`, `test`, `verify`) selects
   one of four disjoint modes:
   - **Project mode:** invoked with no path (walking up to the nearest
     `sisu.toml`), or with a directory holding `sisu.toml`.
     It also covers any file or directory at or under a project's `src/` root
     without frontmatter.
     A file with frontmatter inside a project's `src/` root is a compile error.
   - **Workspace mode (Stage 2):** a root `sisu.toml` with `[workspace]` joins
     multiple member projects under one lockfile, one capability policy, and one
     build cache.
   - **Standalone script mode:** a `.sisu` entry file outside any project's
     `src/` root that starts with an optional `#!` shebang and a `---`
     frontmatter fence.
   - **Manifest-free mode:** a `.sisu` file outside any project's `src/` root
     without frontmatter, a directory outside any project's `src/` root without
     `sisu.toml` (`dir/main.sisu`), or `-e CODE`, preserving
     [ADR 0035](0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md).

   New subcommands manage projects in the same binary: `sisu init`,
   `sisu add`, `sisu update`, `sisu lock`, and `sisu clean`.
   `sisu add` prints a dependency's requested capabilities.
   It never grants any capability unless the user passes `--allow`.

2. **Manifest layout (`sisu.toml`) and `src/` module root.**
   A manifest project's module root is always `src/`.
   Its default entry points are `src/main.sisu` for an executable and
   `src/pkg.sisu` for a library.
   Keeping modules under `src/` keeps `sisu.toml`, `sisu.lock`, docs, and
   scripts outside the module tree.
   `[[bin]]` and `[lib]` entries can declare multiple executables or custom
   entry files, all located inside `src/`.
   Manifest-free folders keep `main.sisu` in the folder root
   ([ADR 0035](0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md)).

   A project declares its metadata, dependencies, optional capabilities it
   requests, and optional declarative native links:

```toml
[project]
name = "tally"
version = "0.1.0"
capabilities = ["fs"]

[dependencies]
http = { git = "https://github.com/org/sisu-http", version = "1.2.0", allow = ["net"] }
parser = { path = "../parser" }

[permissions]
"https://github.com/org/mono//tls-bind" = ["unsafe"]

[profile.release]
opt-level = 2
codegen-units = 1
lto = "off"
allocator = "mimalloc"
strip = false
```

   Profile settings (`opt-level`, `codegen-units`, `lto`, `allocator`, `strip`)
   apply only from the root manifest (or workspace root manifest).
   Dependency `[profile.*]` tables are ignored.
   `codegen-units` accepts `1` to `64`, with no environment variable override
   ([ADR 0045](0045-codegen-units-split-by-default.md)).
   `lto` accepts `"off"` until LTO lands, then adds `"thin"` and `"fat"`.
   CLI flags (`-O`, `--codegen-units`, `--allocator`, `--linker`, `--sanitize`,
   `--rc-checks`) override the selected profile.

3. **Shared root import namespace.**
   Each key in `[dependencies]` reserves that top-level import name in the
   declaring project.
   The key must be a valid lowercase ASCII module name and cannot be `std` or
   `unsafe`.
   Code imports `import http` (the dependency's `src/pkg.sisu`) and
   `import http.client` (its `src/client.sisu`) with the same syntax as local
   modules and `std`.
   Having both a dependency `http` and a local `src/http.sisu` or `src/http/`
   is a compile error.
   The importing project chooses each key in `[dependencies]`.
   Moving a local folder into a workspace member or external repo therefore
   changes no `import` line in the code that uses it.

4. **Path and Git dependencies with single-version MVS and content-hashed locking.**
   No central registry is required.
   Every project has one canonical project identity:
   - **Git project:** its canonical HTTPS Git URL (scheme and host lowercased,
     path case preserved, no credentials, and no trailing `.git` or `/`).
     A repository subdirectory appends `//<subdir>` to that URL.
   - **Internal `path` dependency of an external Git project:** inherits the
     enclosing Git repository's canonical URL, resolved `subdir`, and commit.
     The inherited commit counts as an exact `rev` pin in the conflict rules
     below.
     It cannot escape that repository's root.
     Both `..` paths above the repo root and absolute paths are compile errors.
   - **Root-local `path` dependency:** a `path` entry in the root manifest, in
     a workspace member, or in another root-local project.
     Its identity is its normalized path relative to the root manifest's
     folder.
     Root manifests can reference sibling checkouts such as `../parser`.

   User-side Git URL rewrites (`insteadOf`) handle private SSH remotes without
   splitting project identities.
   Symlinks cannot escape their project's module root (`src/`, or folder root
   when manifest-free), matching
   [ADR 0035](0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md).

   Dependency entries specify one source:
   - `git` plus a SemVer `version` or an exact 40-hex commit `rev`.
     Version tags use `vMAJOR.MINOR.PATCH` at repository root and
     `<subdir>/vMAJOR.MINOR.PATCH` for a monorepo subdirectory.
   - `branch` is allowed only in the root manifest and always locks to a fixed
     commit SHA in `sisu.lock`; transitive Git dependencies reject `branch`.
   - `path` for local projects, obeying the boundary rules above.

   Version resolution uses Go-style Minimal Version Selection (MVS) with no
   backtracking solver:
   - Within one compatible line (same `MAJOR` for `>= 1.0.0`, or same
     `0.MINOR` for `0.x.y`), MVS picks the highest minimum version requested
     across the graph.
   - Only requests from the selected version of each project enter the conflict
     rules.
   - Incompatible major versions, incompatible `0.x` minors, or conflicting
     `rev` pins for one canonical identity fail loudly and name both chains.
   - Mixing `version` with `rev` or `branch` for one canonical identity is a
     conflict.
     It succeeds only if the commit matches the resolved tag commit or
     `[override]` resolves it.
   - Root `[override]` entries redirect one canonical identity to a chosen
     version, commit, or local path for diamond recovery or local patching.
     An override changes only the fetch source and keeps the original logical
     canonical identity for MVS, nominal types, the orphan rule, and
     `[permissions]`.
     Internal `path` dependencies of an overridden project come from the same
     source and keep their inherited Git identity.
     From a local source they have no commit, and any other request for that
     identity is a conflict.

   Lockfile (`sisu.lock`) and safe Git fetch rules:
   - The lock record follows the fetch source.
     For every project fetched from Git, `sisu.lock` records its canonical
     identity, exact commit SHA, and a SHA-256 content hash.
     The hash covers only that project's normalized subtree (just `subdir/` for
     a monorepo project): sorted paths, normalized Git modes (`100644`,
     `100755`, `120000`), and bytes, excluding `.git/`.
   - A project fetched from a local path, including through `[override]`,
     records its canonical identity and dependency edges with no commit SHA and
     no content hash.
   - Every command that reads a lockfile (`build`, `run`, `check`, `test`,
     `verify`) verifies cached Git source trees against `sisu.lock`.
     Any SHA-256 mismatch fails loudly, with or without `--locked` or
     `--offline`.
   - Git fetches disable hooks, smudge/clean filters, `core.fsmonitor`, and
     automatic submodule execution.
     Fetches also restrict transport protocols and reject `ext::` and unsafe
     remote helpers.
   - `--offline` builds strictly from `SISU_CACHE_DIR` and the lockfile with
     zero network calls.
   - `--locked` fails if the lockfile is missing or disagrees with `sisu.toml`.

5. **Static capability guards on dependencies, with zero silent delegation.**
   Every module carries its owning `ProjectId` inside the checker.
   The root project (and its `[workspace]` members in Stage 2) is unrestricted.
   Every external dependency (Git or non-workspace path) starts with **zero**
   privileged capabilities.

   Six capabilities are gated statically at name resolution:

   | Capability | Gated imports, names, and manifest entries |
   | --- | --- |
   | `unsafe` | `import unsafe` ([ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md)) and `[native]` link declarations |
   | `fs` | `std.fs` and its submodules (`read_file` and `write_file` move here) |
   | `net` | `std.net` and its submodules |
   | `process` | `std.process` and its submodules |
   | `env` | `std.env` and its submodules |
   | `signal` | `std.signal` and its submodules |

   Pure `std` modules (`io` interfaces `Reader`/`Writer` and `IoError`, pure
   `path` string ops, `json`, `time`, `rand`, collections, `task`/`sync`) and
   prelude `print`/`eprint`/`read_line` require no capability grant.
   Before external dependencies build, `read_file` and `write_file` move from
   the prelude to `std.fs` (not `std.io`), amending the note in
   [ADR 0015](0015-the-prelude-holds-only-what-almost-every-program-uses.md).
   OS-querying path helpers (such as current working directory or symlink
   resolution) live in `std.fs` or `std.env`, not `std.path`.
   OS handles are `NoCopy`
   ([ADR 0062](0062-nocopy-structs-use-implicit-drop-blocks.md)), and `any`
   rejects move-only types ([ADR 0057](0057-move-only-structs.md)).
   A pure dependency therefore takes a generic `R: Reader & NoCopy` or
   `W: Writer & NoCopy` and never names the handle type.

   Capability rules:
   - **Name-resolution gate (no re-export smuggling):** Check every `import`
     and every qualified name (`b.read_file`, `b.fs.read_file`) after following
     `pub import` re-exports with cycle detection.
     If the target resolves to a gated module or to an item defined in a gated
     module, the referencing project needs that capability.
     `pub import unsafe` is always a compile error.
   - **Root-only authority:** Only the root `sisu.toml` (or workspace root
     `sisu.toml`, or script frontmatter) grants capabilities.
     Direct dependencies grant inline (`allow = ["net"]`), and transitive
     dependencies require an entry in root `[permissions]` keyed by exact
     canonical project identity (including `//<subdir>` when present).
     Each key matches one project only and never covers a whole monorepo.
     In a Stage 2 `[workspace]`, inline `allow` or `[permissions]` inside a
     member `sisu.toml` is a compile error.
   - **No silent delegation:** Granting `net` to `http` never grants `net` to a
     transitive dependency of `http`.
     Any missing grant fails `sisu check` and `sisu build` with the offending
     source span and the full dependency chain.
   - **Honest trust boundary:** `unsafe` and `process` are full escape hatches
     because C FFI calls syscalls directly and `process` spawns executables.
     On Linux, `fs` can also read environment variables via `/proc/self/environ`.
     A dependency granted a capability can intentionally expose safe wrapper
     functions to callers.
     The six capability names audit declared intent and are not an OS sandbox.
   - **Self-declaration and unused-grant warnings:** A project can list
     `capabilities = [...]` in `[project]` so `sisu check` and `sisu verify`
     inside that repo enforce its own ceiling.
     The ceiling does not apply to `*_test.sisu` files.
     A root grant that no reached module uses in a project-wide run produces a
     warning.
     A run of one entry reports no unused grant.
   - **Project coverage, `src/**/*_test.sisu`, `[dev-dependencies]`, and
     dependency diagnostics:** Downstream builds ignore `@test` functions,
     `*_test.sisu` files, and `[dev-dependencies]` inside external
     dependencies.
     Warnings and coverage points inside external dependencies never count in
     the root's `sisu check` or `sisu verify`.
     Compile errors in reached dependency modules still fail the build.
     In project mode with no path, or with the project's directory,
     `sisu check`, `sisu test`, and `sisu verify` cover every `src/**/*.sisu`
     file.
     These runs judge unused items and unused grants over all covered files
     together.
     `pub` items do not warn when the project has a library entry
     (`src/pkg.sisu` or `[lib]`).
     Production modules cannot import a `*_test.sisu` file, and only
     `*_test.sisu` files can import `[dev-dependencies]` keys.
     In-file `@test` functions still test private items
     ([ADR 0058](0058-tests-run-in-isolated-processes-with-compiler-coverage.md)),
     while tests needing `[dev-dependencies]` or extra capabilities live in
     `src/**/*_test.sisu` and access `pub` and `pub(project)` items.

6. **Zero build scripts; declarative native C links gated by `unsafe`.**
   Sisu has no `build.rs` and runs zero project-supplied code at build time.
   A C FFI binding project declares link inputs declaratively under `[native]`:

```toml
[native]
libs = ["sqlite3"]
pkg-config = ["openssl >= 3.0"]

[native.macos]
frameworks = ["Security"]
```

   - `[native]` in any external dependency is rejected unless the root grants
     `"unsafe"` to that project.
   - `libs` and `frameworks` accept only validated identifiers
     (`[A-Za-z0-9_+.-]+`, never starting with `-`), passed directly as
     `-l<name>` or `-framework <name>` to `link.rs`.
   - Each `pkg-config` entry must start with a validated package identifier
     (never `-`), with an optional simple version constraint.
     `sisu` runs `pkg-config --libs` directly with no shell.
     It accepts only validated `-l<name>`, `-L<path>`, `-framework <name>`,
     `-Wl,-framework,<name>`, and `-F<path>` arguments, rejecting all others.
   - Arbitrary compiler flags, linker scripts, and custom code-generation steps
     stay outside `sisu.toml` (committed bindings via `sisu-bindgen` per
     [ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md)).

7. **Standalone scripts with `#!` shebang, `---` frontmatter, and sidecar lockfile.**
   An entry file can start with an optional `#!...` shebang line at byte 0;
   `#!` is rejected in imported modules.
   After the optional shebang and zero or more blank lines, a standalone script
   can start with a frontmatter fence.
   The fence opens with three or more `-` characters at column 0, with no
   infostring.
   It holds TOML and closes with a matching dash count at column 0.

```sisu
#!/usr/bin/env -S sisu run
---
[dependencies]
yaml = { git = "https://github.com/org/sisu-yaml", version = "0.4.0" }
---

import yaml

fn main() {
    print(yaml.version())
}
```

   - An unclosed fence is a syntax error.
   - The lexer keeps original byte offsets in `SourceMap` so diagnostic spans
     and panic line numbers match the script file directly.
   - Frontmatter accepts `[dependencies]`, `[permissions]`, `[override]`, and
     `[profile.*]`.
     It rejects project-only tables (`[project]`, `[workspace]`, `[lib]`,
     `[[bin]]`, `[native]`, `[dev-dependencies]`).
   - Frontmatter is rejected in any imported module and in any file inside a
     project's `src/` tree; a file with frontmatter cannot be imported.
   - `sisu run tool.sisu` resolves into `SISU_CACHE_DIR` with no working-tree
     files created.
     The `sisu run` binary cache key hashes script bytes, resolved dependency
     source trees, and resolved `[native]`/`pkg-config` link inputs.
   - `sisu lock tool.sisu` writes a sidecar `tool.sisu.lock` beside `tool.sisu`
     using the exact `sisu.lock` schema.
     When `tool.sisu.lock` exists, `sisu` verifies it and honors `--offline`
     and `--locked`.

8. **Project-boundary language features: `pub import`, `pub(project)`, `@non_exhaustive`, and coherence.**
   Every module's `ProjectId` lets the single whole-program checker enforce all
   project-boundary rules uniformly:
   - **`pub import`:** `pub import a.b.{X, Y as Z}` re-exports `pub` items, and
     `pub import a.b` (or `as c`) re-exports a module.
     Re-exporting a private or `pub(project)` item as `pub` is a compile error.
     A module re-export colliding with a local module file or another binding
     of the same name is a compile error
     ([ADR 0035](0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md)).
     There is still no `import *` or `pub import *`.
   - **`pub(project)`:** visible to every module with the same `ProjectId`
     (within one `sisu.toml` project, not across workspace members) and private
     to dependents.
     No `pub(super)` or `pub(in ...)` forms exist.
     A `pub` item cannot name a `pub(project)` type in its signature.
     A `pub struct` with a `pub(project)` field stays opaque outside its
     project, and its generated `Display` prints `..`.
     Unused `pub(project)` items warn (`W0012`); unused `pub` items in a
     library (`src/pkg.sisu`) do not.
   - **`@non_exhaustive`:** valid only on `pub enum` (opaque `pub struct`
     already uses private fields).
     Inside the declaring `ProjectId`, `match` stays strictly exhaustive.
     Outside it, the enum counts as having one additional unknown variant.
     A `match` therefore requires a catch-all arm, and that arm is reachable
     and gets no `W0006` warning.
     This changes only compile-time exhaustiveness checking, preserving
     [ADR 0055](0055-attributes.md).
   - **Orphan rule and project-scoped method lookup:** `extend T: I<A>` checks
     `ProjectId` on the outermost type of `T`, of `I`, and of each argument in
     `A` ([ADR 0035](0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md)).
     A conformance supplies method candidates to a project only from four
     sources: that project, the receiver type's project, `std`, or a direct
     dependency of that project.
     Unrelated transitive dependencies therefore cannot cause `E0156` method
     ambiguity inside another project.
     Collisions between two direct dependencies still resolve through qualified
     interface calls (`loud.Shout.shout("hi")`).

9. **Staged delivery inside Horizon 2.**
   - **Stage 1:** single-project `sisu.toml`, `sisu.lock`, path/Git MVS,
     capability guards, `[native]` links, `src/**/*_test.sisu` discovery,
     script `#!` + `---` frontmatter + `<script>.lock`, `pub import`,
     `pub(project)`, `@non_exhaustive`, project-scoped method lookup, and
     `[profile.*]`.
   - **Stage 2:** `[workspace]` multi-project repos (`--package`), plus
     per-module/project incremental object caching (replacing
     [ADR 0045](0045-codegen-units-split-by-default.md)'s greedy CGU split when
     caching is active).

## Why

- **Correctness and verifiability ([ADR 0006](0006-values-correctness-simplicity-readability-performance.md)).**
  Zero build scripts, content-hashed lockfiles, and non-delegating capability
  guards protect every build.
  Compromised pure dependencies cannot silently read files, read environment
  secrets, spawn shells, or open sockets.
  One root manifest (`sisu.toml` or script frontmatter) shows every external
  project that holds `unsafe` or OS authority.
  Project-scoped method lookup stops unrelated transitive dependencies from
  breaking valid method calls in another project.
- **Simplicity.**
  Go-style MVS needs no SAT solver and picks deterministic versions.
  Keeping the resolver inside `sisu` avoids a second tool and binary `.rlib`
  ABI maintenance.
  It also preserves whole-program ownership inference
  ([ADR 0029](0029-parameters-are-borrowed-unless-consumed.md)) and
  definition-checked monomorphization
  ([ADR 0023](0023-generics-are-monomorphized-and-checked-at-the-definition.md)).
- **Cost to values above performance.**
  Adding an I/O dependency or upgrading a library that moves `net` code into a
  new transitive project requires one explicit line in root `[permissions]`.
  Whole-program checking across dependencies waits for Stage 2's incremental
  object cache for very large dependency graphs.

## Prior art

- **Go Modules MVS (`site:go.dev/ref/mod`).**
  Deterministic Minimal Version Selection chooses the highest minimum requested
  version without a backtracking solver and prefixes monorepo subdirectory tags
  as `<subdir>/vX.Y.Z`.
  Sisu adopts MVS with explicit conflict errors on incompatible major lines
  rather than `/v2` path suffixes.
- **Rust RFC 3503 (`github:rust-lang/rfcs@8d546453`, `text/3503-frontmatter.md`).**
  Shebang plus `---` frontmatter parsed natively by the compiler preserves
  exact line numbers for diagnostics.
  Sisu omits RFC 3503's infostring, restricts frontmatter to standalone entry
  scripts, and pairs it with an optional sidecar `<script>.lock`.
- **Deno permissions and object-capability design.**
  Separating ambient OS authority (`fs`, `net`, `process`, `env`) from pure
  library code lets reviewers trust parsers and formatters without auditing
  every line.
  Sisu enforces this statically per project at compile time rather than with
  runtime flags.
- **Rust `pub(crate)`, `pub use`, and `#[non_exhaustive]`, plus Go `*_test.go`.**
  Proven project-boundary visibility, library evolution, and test-file
  conventions, narrowed in Sisu to `pub(project)`, `pub import`,
  `@non_exhaustive` on `pub enum`, and `src/**/*_test.sisu`.

## Considered options

- **Gate `import unsafe` only, leaving `std.fs`/`std.net`/`std.process`/`std.env` open to dependencies.**
  Rejected.
  Pure-Sisu supply-chain attacks could still read secrets and exfiltrate them
  over the network without any root manifest approval.
- **Delegate capability grants down a direct dependency's transitive subtree.**
  Rejected.
  A single `allow = ["net"]` on a web framework would silently grant `net` to
  every transitive parser or helper under it.
- **Explicit prefix (`import dep.http` or `import @http`) for external dependencies.**
  Rejected.
  Adds syntax noise and breaks caller `import` lines when extracting a local
  folder into a workspace member or separate repository.
- **Embed script lock data inside the `.sisu` script file.**
  Rejected.
  Mutating user source files on `sisu lock` creates noisy diffs when transitive
  dependencies update.
- **Precompiled binary project artifacts (`.rlib`-style) from Day 1.**
  Rejected.
  Conflicts with [ADR 0035](0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md)'s
  single whole-program checker and [ADR 0029](0029-parameters-are-borrowed-unless-consumed.md)'s
  whole-program borrowed-parameter inference.
- **A separate `sisu-pkg` wrapper binary.**
  Rejected.
  Breaks the single-binary `sisu` toolchain model and complicates `sisu run`,
  `sisu verify`, and `sisu lsp`.

## Consequences

- When accepted, this ADR closes the "Dependency capability granularity" open
  item in [ADR 0027](0027-what-sisu-is-for.md) and retires the `sisu.toml`
  codegen-unit and LTO ruling in [docs/register.md](../register.md).
- When accepted, it amends the note in
  [ADR 0015](0015-the-prelude-holds-only-what-almost-every-program-uses.md):
  `read_file` and `write_file` move from the prelude into `std.fs` (not
  `std.io`), while `IoError` moves into `std.io`.
- When accepted, it updates [GLOSSARY.md](../../GLOSSARY.md) **Root** (`src/`
  for manifest projects) and amends
  [ADR 0035](0035-a-file-is-a-module-and-its-names-are-private-unless-pub.md).
  Project-wide `sisu check`, `sisu test`, and `sisu verify` cover every
  `src/**/*.sisu` file, and conformance method lookup is project-scoped.
- Planned Milestone 11 modules reserve `pub import`, `pub(...)`, and a top
  `---` fence ([docs/reference/modules.md](../reference/modules.md));
  [ADR 0060](0060-c-ffi-uses-import-unsafe-and-per-call-unsafe.md) proposes
  reserving `import unsafe`.
- Supporting `#!` shebangs and `---` frontmatter in the lexer adds an
  entry-file prefix rule that `selfhost/lexer.sisu` must mirror.
- Horizon 2 `std` design must keep `std.io`, `std.path`, and passed handle
  types (such as `File`) free of ambient OS path-opening methods.
  Pure dependencies then cannot bypass capability guards through method lookup.
- Exact `sisu.toml` / `sisu.lock` field names, error codes, cache directory
  layout, and `sisu add`/`update`/`lock` flags wait for the Horizon 2 packages
  implementation spec.

## Reconsider when

- Single-version MVS causes frequent unresolvable diamond conflicts on real
  Sisu libraries that `[override]` cannot absorb.
  Multi-major side-by-side linking would then need distinct nominal type
  identities and versioned `[permissions]` keys.
- A C library wrapper requires build-time header probing or C source
  compilation that declarative `[native]` entries and committed `sisu-bindgen`
  files cannot cover.
- Large dependency graphs hit whole-program check latency before Stage 2
  incremental checking and object caching land.
