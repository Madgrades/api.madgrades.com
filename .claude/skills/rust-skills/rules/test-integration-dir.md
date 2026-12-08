# test-integration-dir

> Put integration tests in one `tests/it/` crate, rooted at `tests/it/main.rs`

## Why It Matters

Integration tests live in `tests/` at the crate root, separate from `src/`. They test your library's public API as external users would, which ensures you're testing the real public interface, not implementation details.

Cargo compiles each top-level `.rs` file in `tests/` as its own crate and links each one into its own binary. Put everything in one test crate: `tests/it/main.rs`, which Cargo builds as the test target `it` and which declares the test modules, with those modules next to it in `tests/it/`. (A root at `tests/it.rs` would look for its modules directly in `tests/`, so it only works with `#[path]`.) One binary links once, so the suite builds faster, and shared helpers are an ordinary module with no `mod.rs` and no dead-code warnings from crates that don't use every helper. See matklad, ["Delete Cargo Integration Tests"](https://matklad.github.io/2021/02/27/delete-cargo-integration-tests.html).

## Structure

```
my_project/
├── Cargo.toml
├── src/
│   ├── lib.rs
│   └── internal.rs
└── tests/
    └── it/
        ├── main.rs            # The one test binary: declares the modules below
        ├── support.rs         # Shared test utilities
        ├── support/
        │   └── database.rs
        ├── accounts.rs
        └── orders.rs
```

## Bad

```rust
// src/lib.rs
// Mixing integration test logic in library code
#[test]
fn integration_test_full_workflow() {
    // This is a unit test location, not integration
}
```

```
tests/
├── accounts.rs        # One binary
├── orders.rs          # Another binary, linked again
└── common/            # Pulled into each binary separately
```

## Good

```rust
// tests/it/main.rs
mod support;
mod accounts;
mod orders;

// tests/it/accounts.rs
use my_crate::{Client, Config};  // Uses public API only

#[test]
fn test_full_workflow() {
    let config = Config::default();
    let client = Client::new(config);
    
    let result = client.process("input");
    assert!(result.is_ok());
}

#[test]
fn test_error_handling() {
    let client = Client::new(Config::strict());
    
    let result = client.process("invalid");
    assert!(matches!(result, Err(Error::InvalidInput { .. })));
}
```

## Shared Test Utilities

```rust
// tests/it/support.rs
pub mod database;

use my_crate::Config;

pub fn test_config() -> Config {
    Config {
        timeout: Duration::from_secs(5),
        retries: 3,
        debug: true,
    }
}

pub fn setup_test_environment() {
    // Set up test fixtures
}

// tests/it/orders.rs
use crate::support;

use my_crate::Client;

#[test]
fn test_with_shared_config() {
    support::setup_test_environment();
    let client = Client::new(support::test_config());
    // ...
}
```

## Organizing Many Tests

Group by feature with the same self-named layout as `src/`:

```rust
// tests/it/main.rs
mod support;
mod api;

// tests/it/api.rs
mod auth;
mod users;

// tests/it/api/auth.rs
use my_crate::auth::{login, logout};

#[test]
fn test_login_success() { ... }

#[test]
fn test_login_invalid_credentials() { ... }

// tests/it/api/users.rs
use my_crate::users::{create_user, get_user};

#[test]
fn test_create_user() { ... }
```

## Integration vs Unit Tests

| Unit Tests | Integration Tests |
|------------|-------------------|
| In `src/` with `#[cfg(test)]` | In `tests/` directory |
| Access private items | Public API only |
| Test individual functions | Test module interactions |
| Fast, isolated | May be slower |
| `cargo test --lib` | `cargo test --test it` |

## Running Specific Tests

```bash
# Run all tests
cargo test

# Run only integration tests
cargo test --test it

# Run one module of the integration tests
cargo test --test it api::auth

# Run tests matching pattern
cargo test --test it test_login
```

## See Also

- [test-cfg-test-module](./test-cfg-test-module.md) - Unit test modules
- [test-descriptive-names](./test-descriptive-names.md) - Test naming
- [test-tokio-async](./test-tokio-async.md) - Async integration tests
