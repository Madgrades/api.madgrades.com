---
paths:
  - "**/*.rs"
  - "**/Cargo.toml"
---

# Rust

The general rules are in `principles/code.md`; this is what is specific to
Rust. The `rust-skills` skill has the long rule list; this file wins where
they disagree.

## Toolchain

- Pin the toolchain (`rust-toolchain.toml`, or `cargo +<version>`), the same
  version in CI and the Dockerfile. Why: a lint added in a new release should
  not turn CI red by surprise.
- `cargo fmt` on every edit (a PostToolUse hook), `cargo fmt --check` in CI.
- `cargo clippy --workspace --all-targets -- -D warnings`.
- `cargo test --workspace`. Limit jobs (`-j8`) on a shared machine.
- Each worktree uses its own `target/`. Never a shared `CARGO_TARGET_DIR`:
  cargo sees the same crate and hands one worktree's build to another.
- Repo tooling is an `xtask` crate (`cargo xtask <command>`), not a pile of
  shell scripts. Move scripts into it one at a time.

## Lints (workspace `Cargo.toml`)

```toml
[workspace.lints.rust]
unsafe_code = "forbid"
unused_must_use = "deny"

[workspace.lints.clippy]
all = { level = "warn", priority = -1 }
pedantic = { level = "warn", priority = -1 }
# Pedantic lints that are mostly noise in an internal crate.
doc_markdown = "allow"
missing_errors_doc = "allow"
missing_panics_doc = "allow"
must_use_candidate = "allow"
module_name_repetitions = "allow"
# Restriction lints worth having in request paths.
unwrap_used = "warn"
expect_used = "warn"
panic = "warn"
dbg_macro = "warn"
print_stdout = "warn"
todo = "warn"
unimplemented = "warn"
unreachable = "warn"
exit = "warn"
mem_forget = "warn"
unwrap_in_result = "warn"
unused_result_ok = "warn"
# A module with children is foo.rs next to foo/, never foo/mod.rs.
mod_module_files = "deny"
```

`clippy.toml` allows them in tests:

```toml
allow-unwrap-in-tests = true
allow-expect-in-tests = true
allow-panic-in-tests = true
allow-print-in-tests = true
```

Each crate sets `[lints] workspace = true`. With `-D warnings` every `warn`
fails CI. Accept a finding on purpose with
`#[expect(clippy::<lint>, reason = "...")]`, never a bare `allow`.

## Idioms

- No `unwrap`, `expect` or `panic!` outside tests. Return an error.
- Errors: `thiserror` for library error enums, `anyhow` only in binaries and
  tooling. Map to the transport's status once, at the edge.
- Enums with data for states; newtypes for ids and units (`UserId`,
  `Cents`); typed structs for jsonb, never `serde_json::Value` passed around.
- Money: integer minor units. Release profile keeps `overflow-checks = true`
  so an overflow fails the request instead of wrapping.
- Self-named module files (`foo.rs` + `foo/`), never `mod.rs` (tests
  included), no `#[path]`.
- Default to private; widen to `pub(super)` or `pub(crate)` only as far as
  callers need.
- Layers: transport (handlers, wire conversion), application (use cases,
  transactions, outbound calls), domain (pure types and rules), persistence
  (SQL). Domain depends on none of the others.
- Async: tokio. Do not hold a `std::sync` lock across `.await`. A
  `tokio::sync::Mutex` guard across `.await` is fine when the work needs it.
- Renaming a field stored as JSON: `#[serde(rename = "new", alias = "old")]`
  and keep the alias until a migration rewrites every document.

## Testing (see principles/testing.md for the map)

- **Unit:** `#[cfg(test)] mod tests` in the same file. googletest matchers in
  new and touched tests: `expect_that!(value, matches_pattern!(Foo { bar:
  eq(3), .. }))` prints the whole value and keeps going, so one run shows
  every broken expectation. `matches_pattern!` expands to a self import
  clippy flags; put `#[expect(clippy::unnecessary_self_imports, reason =
  "googletest's matches_pattern! expands to one")]` on the test module.
- **Property:** `proptest` for invariants (round trips, totals, ordering).
- **Database:** `#[sqlx::test]` gives each test its own database with
  migrations applied; or testcontainers starting one Postgres per test
  binary, migrations into a template database, and a copy per test
  (`CREATE DATABASE ... TEMPLATE`). A `migrations_test` applies up, down, up
  on an empty database and diffs the schema.
- **API and handlers:** start the tonic server in-process on a random port
  (or call the service impl through `tower::ServiceExt::oneshot`) with the
  real auth layer and a test token signer accepted only in test mode. One
  authz matrix test per RPC, driven by a table of (caller, expected code).
- **External services:** recorded responses in `tests/fixtures/`, replayed
  through the same parsing code; goldens compared with `insta` snapshots or
  saved binary protos (`UPDATE_GOLDENS=1 cargo test` rewrites, then review
  the diff). Never call the paid API from `cargo test`.
- **Concurrency:** fire the same request from several tasks with
  `tokio::join!` or `JoinSet` and assert exactly one winner; `loom` for
  hand-written lock-free code.
- **Fuzzing:** `cargo fuzz` targets for parsers of untrusted input; each
  crash becomes a unit test.
- **Performance:** `criterion` benches for hot paths; compare before and
  after.
- **Coverage:** `cargo llvm-cov` in CI with a floor that only rises.
- Integration tests are one crate: `tests/it/main.rs` declares one module
  per behavior (`tests/it/accounts.rs`), and shared setup is
  `tests/it/support.rs` (children in `tests/it/support/`). One binary links
  the crate once, and support is an ordinary module.

## Server defaults

- tonic for gRPC, tonic-web (or Connect) for browsers, sqlx with compile-time
  checked queries and the offline cache (`cargo sqlx prepare -- --all-targets`,
  `.sqlx/` committed).
- After merging two branches that touched the same query, run the cache
  check; git merges the cache files as text without a conflict, leaving
  entries no query matches. (learned on a production app)
- One JSON log line per event in the shape the log platform reads.
- Shared client logic: a pure crate built for `wasm32-unknown-unknown` with a
  small release profile (`opt-level = "z"`, LTO, one codegen unit, abort on
  panic, stripped).
