# Contributing

## Setup

The dev container in `.devcontainer/v2/` has everything the server needs: Rust, [buf](https://buf.build), Google's [api-linter](https://linter.aip.dev), [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov) and [sqlx-cli](https://github.com/launchbadge/sqlx/tree/main/sqlx-cli), at the versions `.github/workflows/v2.yml` pins. Outside it, install those yourself; `rust-toolchain.toml` pins the Rust version, and rustup installs it on the first `cargo` command.

## Running

From `v2/`, start the server with `cargo run`. It needs no setup: without a configuration file it runs with the defaults for local development, listening on `0.0.0.0:8080`. It takes gRPC over HTTP/2 without TLS, which `buf curl` sends with `--http2-prior-knowledge` and `grpcurl` with `-plaintext`, and gRPC-Web over HTTP/1.1 or HTTP/2:

```sh
cargo run
buf curl --protocol grpc --http2-prior-knowledge \
  http://localhost:8080/madgrades.v2.VersionService/GetVersion
grpcurl -plaintext localhost:8080 list
```

The server serves the newest course-db release in `data/course-db/`, or downloads the latest from GitHub into it when there's none, which takes a minute; until then the data's methods return `UNAVAILABLE`. To work offline, put a release there yourself as `data/course-db/<tag>.sqlite`, such as the dev database, which has the test fixture's course data, and turn the checks off with `no_updates` in a configuration file:

```sh
cargo xtask dev-db
mkdir -p data/course-db && cp target/sqlx/dev.sqlite data/course-db/dev.sqlite
echo 'course_data { no_updates {} }' > offline.textproto
MADGRADES_CONFIG=offline.textproto cargo run
```

The server keeps accounts in `api.sqlite`, which it creates in the current directory and migrates when it starts.

The rate limits log a summary of calls every ten minutes: the busiest callers at `info` and the rest at `debug`, which `RUST_LOG=madgrades_api::limits=debug` shows. A personal token's limit is stored with its account, 1,000 calls refilling at 20 a second by default. To raise one, change its row's `rate_burst` and `rate_per_second` in `api.sqlite`'s `accounts`, each a whole number from 1 to 4,294,967,295; the server picks it up on the account's next call.

### Configuration

The server reads its configuration from the [textproto](https://protobuf.dev/reference/protobuf/textformat-spec/) file that `MADGRADES_CONFIG` names: a `madgrades.config.v1.Config` message, defined with every field's meaning and default in [`proto/madgrades/config/v1/config.proto`](proto/madgrades/config/v1/config.proto). [`config/example.textproto`](config/example.textproto) sets every field, as production would; the tests parse it, so it stays valid. Without `MADGRADES_CONFIG`, the server runs with the defaults for local development, and every field it leaves out takes its default. A field the message doesn't have, or a value that isn't valid, stops the server with an error that names the field:

- `listen_address`: the address to listen on, `0.0.0.0:8080` by default.
- `base_uri`: the URL people reach the server at, `http://localhost:8080` by default. GitHub sends people back to it after they sign in.
- `api_db_path`: the path to `api.sqlite`, `api.sqlite` by default, or `:memory:` for a database that's gone when the server stops.
- `backups { dir kept }`: a directory to back `api.sqlite` up to when the server starts and every day after, and how many days to keep the last backup of, 7 by default. Without it, there are no backups.
- `github_app { client_id }`: the GitHub OAuth app people sign in with. Without it, sign-in is off.
- `trusted_proxy`: `true` when the server is behind a reverse proxy that appends the client's address to `X-Forwarded-For`, `false` by default. The per-address rate limits (the site key's, and those for requests without a token) then count the header's last entry rather than the connection's, and `/v1` forwards that address to Rails. Leave it off when clients reach the server directly, or they can pick their own address.
- `v1_uri`: the URL of the v1 server, such as `http://api-v1:80`. The server forwards `/v1` and `/assets` to it. Without it, the server doesn't serve `/v1`.
- `course_data { dir update_interval no_updates }`: the directory the server keeps course-db's releases in, in its `course-db/` folder, `data` by default, and how often it checks for a new release, every hour by default, such as `update_interval { seconds: 600 }`. With `no_updates {}`, it stops checking once it has a release.

Secrets never go in the file. The server reads them from environment variables:

- `MADGRADES_GITHUB_CLIENT_SECRET`: the GitHub OAuth app's client secret, required with `github_app`.
- `MADGRADES_COOKIE_KEY`: the key that signs and encrypts cookies, at least 64 bytes in base64. Without it, the server makes one when it starts, so everyone is signed out when it restarts.
- `MADGRADES_CHECK_KEY`: the key our automated checks send through the site, in `madgrades-check`, at least 32 characters, such as from `openssl rand -hex 32`. The site key's calls that carry it count against one bucket of their own rather than their address's, so a check never spends the budget of the visitors who share its network. Without it, every call through the site is a visitor's.
- `MADGRADES_GITHUB_TOKEN`: a GitHub token the server checks course-db's releases with, which raises GitHub's rate limit of 60 calls an hour per address. It needs no scopes, since the releases are public. Without it, the server checks without one.

One setting that isn't a secret comes from the environment too, since it differs per deployment while the file is shared by every deployment of its kind:

- `MADGRADES_COURSE_DB_RELEASE`: the tag of the course-db release to serve, such as `db-2026-12-13-6da653d`, which Madgrades/dockerfiles pins per environment. The server then serves that release and no other, whether or not it's the latest or a pre-release, downloads it if it isn't on disk, and makes no further requests to GitHub. It keeps the release before on disk and removes the rest. Without it, or empty, the server serves the release GitHub marks as the latest, which course-db moves only once production pins a release.

Over plain HTTP, as on `localhost`, all of them are optional, but when `base_uri` is `https`, the server refuses to start without `github_app` and the cookie key. It also refuses to start while a variable it used to read instead of the file is set, such as `MADGRADES_BASE_URL`, and names the field that replaced it, so a deployment that hasn't moved to the file doesn't run on the defaults.

### Signing in locally

To sign in on your own machine, [register a GitHub OAuth app](https://github.com/settings/applications/new) with `http://localhost:8080` as its homepage URL and `http://localhost:8080/auth/github/callback` as its callback URL. Generate a client secret on the app's page, then start the server with the app's client ID in a configuration file and its secret in the environment:

```sh
echo 'github_app { client_id: "<the client ID>" }' > local.textproto
export MADGRADES_CONFIG=local.textproto
export MADGRADES_GITHUB_CLIENT_SECRET=<the app's client secret>
export MADGRADES_COOKIE_KEY="$(openssl rand -base64 64 | tr -d '\n')"
cargo run
```

Open `http://localhost:8080`, not `127.0.0.1`, and sign in. The session cookie is `Secure`, which Chrome and Firefox allow over plain HTTP only on `localhost`. Then make a token at `/account/tokens` and call the API with it:

```sh
curl -H "Authorization: Bearer mg_..." -H "Content-Type: application/json" \
  -d '{"pageSize": 1}' http://localhost:8080/madgrades.v2.CourseService/ListCourses
```

Keep the app's secret out of the repository, and use a separate OAuth app in production.
The API's docs are at [localhost:8080/docs](http://localhost:8080/docs), generated from the `.proto` files.

## Commands

Without a command, or with `serve`, the binary runs the server. Its other commands work on the `api.sqlite` that `api_db_path` names, with the same configuration file and variables as the server, and can run while it's serving. `cargo run -- help` lists them.

### The site key

madgrades.com calls the API with the site key, which works only from its origin and is rate-limited per client address. Make it with:

```sh
cargo run -- site-key create --origin https://madgrades.com
```

It prints the key, which isn't stored anywhere, so it's shown only this once. Running it again for the same origin makes a new key and the old one stops working. For a local copy of the site, use its origin, such as `http://localhost:3000`.

A new key gets the default limit, `Limit::SITE` in `src/accounts/store.rs`: a bucket of 9,600 calls that refills at 96 a second, 600 pages and 6 pages a second, since each page the site renders is charged as 16 calls ([design](docs/design.md#rate-limits)). A new key for an origin keeps the old key's limit, and changing the default doesn't change existing keys. List the keys' limits, and change one, with:

```sh
cargo run -- site-key list
cargo run -- site-key set-limit --origin https://madgrades.com --burst 9600 --per-second 96
```

The burst is at least 16, one page. The new limit takes effect on the key's next call, without a restart. On a server, run them in the api-v2 container, such as `docker compose exec api-v2 madgrades-api site-key list`.

### Importing v1's accounts

`import-v1` reads CSV exports of v1's `users` and `identities` tables. Export them from v1's MySQL database with MySQL's default escaping, on the database's host, into the directory its `secure_file_priv` setting allows (`SHOW VARIABLES LIKE 'secure_file_priv'`):

```sql
SELECT id, name, email, created_at, api_token FROM users
  INTO OUTFILE '/var/lib/mysql-files/users.csv'
  CHARACTER SET utf8mb4
  FIELDS TERMINATED BY ',' OPTIONALLY ENCLOSED BY '"' ESCAPED BY '\\'
  LINES TERMINATED BY '\n';

SELECT user_id, provider, uid FROM identities
  INTO OUTFILE '/var/lib/mysql-files/identities.csv'
  CHARACTER SET utf8mb4
  FIELDS TERMINATED BY ',' OPTIONALLY ENCLOSED BY '"' ESCAPED BY '\\'
  LINES TERMINATED BY '\n';
```

For example, with those statements in `export.sql`, as a user with the `FILE` privilege:

```sh
mysql --host "$DATABASE_HOST" --user "$DATABASE_USERNAME" -p "$DATABASE_NAME" < export.sql
```

Then import them:

```sh
cargo run -- import-v1 --users users.csv --identities identities.csv
```

It backs `api.sqlite` up first if the configuration has `backups`, imports everything in one transaction, and prints what it did. Each user with a `github` identity becomes the account for that GitHub user, and their v1 token keeps working, stored as its hash like any other. Users without a GitHub identity are skipped. Running it again updates the accounts rather than duplicating them, takes a token changed on v1 since, deletes one v1 no longer has, and never touches a token made on v2 or the name and email of someone who has signed in to v2. An account whose owner has regenerated or deleted their v1 token on v2 and has other tokens doesn't get it back.

The exports have v1's tokens and people's emails in plain text, so delete them after the import.

## Testing

CI runs these on every pull request that changes `v2/`, and you can run them from `v2/` before pushing:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask prepare --check
cargo llvm-cov --fail-under-lines 90
```

The tests in `tests/it/`, one test crate, send requests to the router from `madgrades_api::app` without a socket, call the services over a socket with tonic's generated clients, with gRPC-Web over HTTP/1.1 and with Connect's JSON and protobuf, and run the built binary to check its configuration and its shutdown. Coverage includes the binary, so new code needs tests to keep lines above 90%.

Calls to the gRPC services under `/madgrades.v2.*` need an API token unless `PUBLIC_PREFIXES` in `src/accounts/auth.rs` lists them. Tests make one with `state.accounts().create_test_token()` on an `AppState` whose `api_db` is `:memory:`. An `AppState` has no course data until `serve` opens a release from its data directory, so tests that serve write the fixture there with `tests/it/support.rs`'s `write_release` and set no update interval, so nothing calls GitHub; tests inside the crate swap the fixture into `state.course_db()` instead. The sign-in tests in `tests/it/accounts.rs` run against a local stand-in for GitHub's OAuth and REST endpoints, which `config::GitHub`'s URLs point to.

To add a table or change one in `api.sqlite`, add the next numbered file to `migrations/`, such as `0002_<what>.sql`; `sqlx::migrate!` embeds them all in the binary. Never change a migration that's been merged: servers that have applied it won't apply it again, and sqlx refuses to start when an applied migration's checksum changes. Tables are `STRICT`, and a column that only applies to some rows belongs in its own table, as each kind of account's details do.

A bad release is undone by starting the one before it on the database the new one has migrated. So each migration says the oldest server that can still use the database after it, by the number of that server's newest migration, on a line of its own:

```sql
PRAGMA user_version = 4;
```

An older server refuses to start on it. Something new that older servers never touch, such as a table or a column with a default, keeps the number of the migration before it. A migration that removes or changes what servers use gives the number of the first server that no longer uses it, so that server has to be released first: a migration that gives its own number can't be undone, and the release service refuses it ([madgrades.com's `deploy/api-release`](https://github.com/Madgrades/madgrades.com/tree/main/deploy/api-release)). A test checks that the line is there, but not that it's true. Never use the number of a migration that was released and then reverted again: the live database has it applied.

### SQL

Every query follows the [SQL style guide](docs/sql-style.md), which CI checks with sqlfluff. Queries go through [sqlx](https://github.com/launchbadge/sqlx). A static query uses its macros, which check it against the schema when it's compiled: `query_file!`, `query_file_as!` and `query_file_scalar!` for a query in a `.sql` file, and `query!`, `query_as!` and `query_scalar!` for one short enough to stay on one line; SQL that depends on a request, such as a List's filters and order, is built with `QueryBuilder` from fixed strings, with every value from the request bound as a parameter. The macros read the offline cache in `.sqlx/`, so building needs no database. When you add or change a query, make a dev database with both of the server's schemas, `api.sqlite`'s migrations and the course-db fixture's tables, and rewrite the cache from it:

```sh
cargo xtask prepare
```

It makes the database at `target/sqlx/dev.sqlite` and runs `cargo sqlx prepare -- --all-targets` against it; commit the changed `.sqlx/` files with the query. CI runs `cargo xtask prepare --check`, which fails if the cache is out of date. To build against the dev database directly while writing a query, run `cargo xtask dev-db` and export the `DATABASE_URL` it prints.

## Changing the API

The `.proto` files in `proto/` define the API, and their comments are its reference, so every message, field and method needs one, in Markdown, and every method's comment has an example request and response in protobuf text format, as the existing methods write them. Follow the [AIPs](https://aip.dev): resources have a `name`, and methods are the standard Get and List or custom methods. The API is gRPC and gRPC-Web only, so methods have no `google.api.http` annotation; `api-linter.yaml` turns off the rule that asks for one. Each service has a module in `src/services/` that implements the trait tonic generates for it, and `src/services.rs` routes it. A method parses its request first, its names with `services::names` and a List's or search's fields with `ListRequest::parse`, `SearchRequest::parse` or, for courses, `CourseSearchRequest::parse`, and then answers through `services::respond`, which reads the current course data, caches the response by the data's version, and returns `UNAVAILABLE` before there's any. Errors from the data become gRPC codes in `services::status`. The services' tests call them over gRPC against the fixture with `services::testing::Server`, and the matrix in `src/services.rs` checks every method's authorization.

The server's Rust types, its gRPC services, its configuration's types and its docs pages are generated from a descriptor set of the `.proto` files and their imports with their comments, which `build.rs` builds with `buf build` on every build that changes a `.proto` file. It isn't committed, since git can't merge a binary file. So the build needs buf 1.76.0, the version `build.rs` pins (`BUF_VERSION`), on the `PATH` or named by the `BUF` variable; any other version stops the build with a message, since the set's bytes differ between versions. The dev container, CI and the Dockerfile install it. Reflection serves the set too, without the configuration's package, `madgrades.config.v1`, which `build.rs` leaves out of the API's copy, as the docs do. madgrades.com builds its own copy from this repo's `proto/` with the same buf (its `npm run proto:sync`).

CI checks the `.proto` files from `proto/` with these, so run them too:

```sh
buf lint
buf format -d --exit-code
buf build -o /tmp/protos.binpb
api-linter --config api-linter.yaml --descriptor-set-in /tmp/protos.binpb madgrades/v2/*.proto
```

CI also runs `buf breaking` against the pull request's base, so a change that would break clients, such as renaming or removing a field, fails. `buf format -w` fixes formatting, and `buf dep update` updates the googleapis dependency in `buf.lock`.
