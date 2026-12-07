# Contributing

## Setup

The dev container in `.devcontainer/v2/` has everything the server needs: Rust, [buf](https://buf.build), Google's [api-linter](https://linter.aip.dev) and [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov). Outside it, install those yourself; `rust-toolchain.toml` pins the Rust version, and rustup installs it on the first `cargo` command.

## Running

From `v2/`, start the server with `cargo run`. It listens on `0.0.0.0:8080`, which `MADGRADES_ADDR` changes, and reports the data version in `MADGRADES_DATA_VERSION`:

```sh
MADGRADES_DATA_VERSION=v2026.1 cargo run
curl localhost:8080/v2/version
```

The server keeps accounts in `api.sqlite`, which it creates in the current directory and migrates when it starts. These variables configure it, and all of them are optional:

- `MADGRADES_API_DB`: the path to `api.sqlite`, or `:memory:` for a database that's gone when the server stops.
- `MADGRADES_BACKUP_DIR`: a directory to back `api.sqlite` up to when the server starts and every day after. Without it, there are no backups.
- `MADGRADES_BACKUPS_KEPT`: how many backups to keep, 7 by default.
- `MADGRADES_BASE_URL`: the URL people reach the server at, `http://localhost:8080` by default. GitHub sends people back to it after they sign in.
- `MADGRADES_GITHUB_CLIENT_ID` and `MADGRADES_GITHUB_CLIENT_SECRET`: the GitHub OAuth app people sign in with. Without them, sign-in is off.
- `MADGRADES_COOKIE_KEY`: the key that signs and encrypts cookies, at least 64 bytes in base64. Without it, the server makes one when it starts, so everyone is signed out when it restarts.

### Signing in locally

To sign in on your own machine, [register a GitHub OAuth app](https://github.com/settings/applications/new) with `http://localhost:8080` as its homepage URL and `http://localhost:8080/auth/github/callback` as its callback URL. Generate a client secret on the app's page, then start the server with the app's credentials:

```sh
export MADGRADES_GITHUB_CLIENT_ID=<the app's client ID>
export MADGRADES_GITHUB_CLIENT_SECRET=<the app's client secret>
export MADGRADES_COOKIE_KEY="$(openssl rand -base64 64 | tr -d '\n')"
cargo run
```

Open `http://localhost:8080`, not `127.0.0.1`, and sign in. The session cookie is `Secure`, which Chrome and Firefox allow over plain HTTP only on `localhost`. Then make a token on the page and use it:

```sh
curl -H "Authorization: Bearer mg_..." localhost:8080/v2/version
```

Keep the app's secret out of the repository, and use a separate OAuth app in production.

## Testing

CI runs these on every pull request that changes `v2/`, and you can run them from `v2/` before pushing:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo llvm-cov --fail-under-lines 90
```

The tests in `tests/` send requests to the router from `madgrades_api::app` without a socket, and also run the built binary to check its configuration and its shutdown. Coverage includes the binary, so new code needs tests to keep lines above 90%.

Routes under `/v2` need an API token unless `PUBLIC_PATHS` in `src/accounts/auth.rs` lists them. Tests make one with `state.accounts().create_test_token()` on an `AppState` whose `api_db` is `:memory:`. The sign-in tests in `tests/accounts.rs` run against a local stand-in for GitHub's OAuth and REST endpoints, which `config::GitHub`'s URLs point to.

To add a table or change one in `api.sqlite`, add the next numbered file to `migrations/` and list it in `MIGRATIONS` in `src/api_db.rs`. Never change a migration that's been merged, since servers that have applied it won't apply it again.

## Changing the API

The `.proto` files in `proto/` define the API, and their comments are its reference, so every message, field and method needs one. Follow the [AIPs](https://aip.dev): resources have a `name`, methods are the standard Get and List or custom methods, and each has a `google.api.http` GET mapping.

The server's Rust types are generated from `proto/descriptor.binpb`, a descriptor set built from the `.proto` files, so the build needs neither buf nor protoc. After changing a `.proto` file, rebuild it from `proto/` and commit it with the change:

```sh
buf build --exclude-imports -o descriptor.binpb
```

CI checks the `.proto` files from `proto/` with these, so run them too:

```sh
buf lint
buf format -d --exit-code
buf build -o /tmp/protos.binpb
api-linter --descriptor-set-in /tmp/protos.binpb madgrades/v2/*.proto
```

CI also runs `buf breaking` against the pull request's base, so a change that would break clients, such as renaming or removing a field, fails. `buf format -w` fixes formatting, and `buf dep update` updates the googleapis dependency in `buf.lock`.
