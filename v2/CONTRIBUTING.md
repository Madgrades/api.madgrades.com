# Contributing

## Setup

The dev container in `.devcontainer/v2/` has everything the server needs: Rust, [buf](https://buf.build), Google's [api-linter](https://linter.aip.dev), [gnostic](https://github.com/google/gnostic)'s `protoc-gen-openapi` and [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov). Outside it, install those yourself; `rust-toolchain.toml` pins the Rust version, and rustup installs it on the first `cargo` command.

## Running

From `v2/`, start the server with `cargo run`. It listens on `0.0.0.0:8080`, which `MADGRADES_ADDR` changes, and reports the data version in `MADGRADES_DATA_VERSION`:

```sh
MADGRADES_DATA_VERSION=v2026.1 cargo run
curl localhost:8080/v2/version
```

The API's docs are at [localhost:8080/docs](http://localhost:8080/docs), generated from the `.proto` files.

## Testing

CI runs these on every pull request that changes `v2/`, and you can run them from `v2/` before pushing:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo llvm-cov --fail-under-lines 90
```

The tests in `tests/` send requests to the router from `madgrades_api::app` without a socket, and also run the built binary to check its configuration and its shutdown. Coverage includes the binary, so new code needs tests to keep lines above 90%.

## Changing the API

The `.proto` files in `proto/` define the API, and their comments are its reference, so every message, field and method needs one, in Markdown, and every method's comment has an example request and response. Follow the [AIPs](https://aip.dev): resources have a `name`, methods are the standard Get and List or custom methods, and each has a `google.api.http` GET mapping. Each service has a module in `src/services/` that routes its methods.

The server's Rust types and its docs pages are generated from `proto/descriptor.binpb`, a descriptor set built from the `.proto` files and their imports with their comments, so the build needs neither buf nor protoc. `openapi.yaml` is generated from them too. After changing a `.proto` file, rebuild both from `proto/` and commit them with the change:

```sh
buf build -o descriptor.binpb
buf generate
```

CI checks the `.proto` files from `proto/` with these, so run them too:

```sh
buf lint
buf format -d --exit-code
buf build -o /tmp/protos.binpb
api-linter --descriptor-set-in /tmp/protos.binpb madgrades/v2/*.proto
```

CI also runs `buf breaking` against the pull request's base, so a change that would break clients, such as renaming or removing a field, fails. `buf format -w` fixes formatting, and `buf dep update` updates the googleapis dependency in `buf.lock`.
