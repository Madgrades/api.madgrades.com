# Rust organization

Read `SKILL.md` first; this file covers what is specific to Rust.

## Modules and files

- **Self-named files, not `mod.rs`.** A module `foo` with children is
  `foo.rs` (declares `mod bar;`) plus a `foo/` folder holding `bar.rs`. The
  Rust Reference encourages this form because it "avoids having many files
  named `mod.rs` within a project". Clippy's `mod_module_files = "deny"`
  enforces it.
- **One module per concept.** Named for a domain noun (`edit_key`,
  `short_code`), a service (`order_scan`), or an RPC group
  (`order_service/people`). `snake_case` (Rust API Guidelines, C-CASE).
- **No `#[path]` attributes.** They make the file tree lie about the module
  tree.
- **No grab-bag modules.** No `utils.rs`, `helpers.rs`, `common.rs`,
  `misc.rs`.

## Visibility

Default to private. Widen only as far as the callers need:

| Who calls it | Use |
| --- | --- |
| Only this module | private (no `pub`) |
| The parent module and its other children | `pub(super)` |
| Other modules in the crate | `pub(crate)` |
| Integration tests in `tests/` or another crate | `pub` |

A crate whose integration tests import it must make what they call `pub`.
That is not a reason to make everything `pub`: keep internals `pub(super)`
or `pub(crate)` so the compiler shows the real surface of each layer.

## Layers

| Layer | Folder | Holds | Speaks |
| --- | --- | --- | --- |
| Transport | `transport/grpc/` | handlers, request validation, wire to domain conversion, status mapping | `pb::` types at the edge, domain types inside |
| Application | `application/` | use cases: own the transaction, authorize, orchestrate, workers, outbound calls | domain types |
| Domain | `domain/` | pure rules and types | domain types; no I/O, no sqlx, no tonic |
| Persistence | `persistence/` | SQL, one repository per aggregate | rows in, domain types out |

Transport calls application; application calls domain and persistence;
persistence may use domain types; domain depends on none of them. New code
goes in the right layer even when its neighbours do not.

A handler converts the request to a domain type once, at the top, and the
result back once, at the bottom. Do not pass `pb::` types or raw
`serde_json::Value` into application or domain code.

## Splitting a big file

Split at seams that already exist, never at a line number:

- **A gRPC service.** A trait impl must be one `impl` block, so keep
  `impl pb::order_service_server::OrderService for OrderServiceImpl` in
  `order_service.rs` with one-line methods that delegate to inherent methods
  in `order_service/<group>.rs`, each with its own
  `impl OrderServiceImpl { pub(super) async fn ... }`. Group by resource or
  RPC family, not by verb.
- **A large inherent `impl`.** Several `impl Foo` blocks may live in
  different modules of the crate; move each group of related methods to a
  child module named for the group.
- **A domain type with many operations.** Keep the type and its invariants
  in `order.rs`; move families of operations to children (`order/lines.rs`,
  `order/charges.rs`).
- **Conversions.** One file per resource (`conversions/order.rs`), kept in
  transport, the only layer that sees wire types.

## Tests

- **Unit tests** in the same file in `#[cfg(test)] mod tests`. When they
  outgrow it, move them to a child file named for the behaviour
  (`changes/line_tests.rs`).
- **Integration tests** in `tests/`, one file per behaviour or RPC family.
  A target that outgrows one file becomes a folder that is still one binary:
  `tests/order_people_test/main.rs` holds the fixture and declares one module
  per behaviour, each starting with `use super::*;`.
- **Shared test setup.** Every top-level file in `tests/` is its own crate,
  so shared code goes in `tests/support/mod.rs` with files named for what
  they provide (`database.rs`). `mod.rs` is right here: `tests/support.rs`
  would compile as an empty test crate.
- **Fixtures** in `tests/fixtures/` or a `testdata/` folder next to the
  module that reads them.

## Crate or module?

Stay with modules in one crate. Reach for a new workspace crate only for a
hard boundary the compiler should enforce (a pure crate that must not see
tonic or sqlx, or one built to WebAssembly for the client) or a real
build-time win. Then use matklad's flat layout: `crates/<name>/`, folder name
equal to crate name.

## Naming (Rust API Guidelines)

- C-CASE: `UpperCamelCase` types and traits, `snake_case` modules and
  functions, `SCREAMING_SNAKE_CASE` constants.
- C-CONV: `as_` is free and borrowed, `to_` is costly, `into_` consumes.
- C-GETTER: no `get_` prefix on getters.
- C-WORD-ORDER: one word order across the crate (`ParseEtagError`).
- When callers write the module path, do not repeat it in the item name
  (`edit_key::generate`, not `edit_key::generate_edit_key`).

## Imports and names per layer

- **Import types by name** (`use crate::pb::OrderAction;`).
- **Import functions through their parent module**
  (`conversions::to_pb_timestamp`), so a call site shows where it comes from.
- **Keep a module prefix only where it tells two things apart**: in
  transport, `Order` is the domain type and `pb::Order` the wire one.
- **In a match over one enum**, use `Self::`, or a function-scope alias. No
  module-level glob import of variants (clippy `enum_glob_use`).
- **Names say which shape you hold.** A row struct ends in `Row`
  (`OrderRow`), a domain type has the plain name, wire types keep their
  generated names.

## Renaming a field of a stored document

A Rust field stored as JSON is also a storage key. Renaming it without care
makes every stored document lose that value silently (serde fills the
default). Keep reading the old key and write the new one:

```rust
#[serde(rename = "added_tip_cents", alias = "tip_cents")]
pub added_tip_cents: u32,
```

- `alias` is read-only: old documents still decode, and each is rewritten
  under the new key the next time it is saved.
- SQL that reads the key out of the jsonb does not go through serde. Check it
  reads both keys, or backfill first.
- The wire is separate: a proto field keeps its name and number.
- Remove the alias only after a migration has rewritten every stored
  document.
- A rename that changes a value's meaning or shape is not a rename. Add a
  new field and convert on read.
