# api.madgrades.com architecture

How the system is put together. Written for an engineer who has not read
the code. Keep it current: a new top-level folder, layer or boundary is
added here in the same PR. v2's full design, its data, API, accounts, limits
and docs, is [v2/docs/design.md](../v2/docs/design.md); this page is the
map.

## Repo map

| Path | What it is |
| --- | --- |
| `v1/` | The Rails app serving the `/v1` API, with MariaDB and Elasticsearch. |
| `v2/src/` | The v2 server, a library crate (`lib.rs`) and its binary (`main.rs`). |
| `v2/proto/` | The API's `.proto` files and the descriptor set built from them. |
| `v2/migrations/` | `api.sqlite`'s migrations. |
| `v2/.sqlx/` | sqlx's offline cache of the checked queries. |
| `v2/xtask/` | Repo tooling, `cargo xtask`: the dev database and the query cache. |
| `v2/templates/` | The askama templates for the pages and the docs. |
| `v2/tests/` | Integration tests, one crate (`it/main.rs`) with a module per behavior, and fixtures. |
| `.github/workflows/` | CI for v1 and v2, and the image builds. |

## System diagram

```mermaid
flowchart LR
  Site["madgrades.com"] -- "gRPC-Web" --> V2["v2 server"]
  Clients["Other clients"] -- "Connect JSON, gRPC, /v1 JSON" --> V2
  Assistants["AI assistants"] -- "MCP at /mcp" --> V2
  V2 -- "/v1, /assets" --> V1["v1 Rails app"]
  V2 --> CourseDb[("course-db.sqlite, read-only")]
  V2 --> ApiDb[("api.sqlite")]
  V2 -- "hourly release check" --> Releases["course-db GitHub releases"]
  V1 --> MariaDB[("MariaDB")]
  V1 --> ES[("Elasticsearch")]
```

## Layers

v2's modules by feature, each with its transport, logic and SQL together
today:

- `services/`: the gRPC services (transport). Each method parses its
  request once (resource names in `services::names`, lists and searches
  into `data`'s `ListRequest` and `SearchRequest`), reads the current
  `course-db.sqlite` through the response cache, and converts the rows to
  wire messages; `services::status` maps errors to gRPC codes.
  `services::mcp` is the MCP server at `/mcp`, whose tools call the
  services' methods in-process.
- `accounts/`: the pages (landing, account, tokens, sign-in), tokens and
  when they were last used, the token check, site keys, the v1
  import.
- `limits`: the rate limiter, a layer over the router.
- `data/`: `course-db.sqlite`: opening, updates, queries and search. The
  updater runs in `serve` and fills `data::CourseDb`, which is empty until
  the first release opens.
- `api_db`: `api.sqlite`: the connection, migrations and backups.
- `docs/`: the docs pages, from the descriptor set.
- `v1`: forwarding `/v1` to the Rails app.

Imports point down: `services` uses `data` and `accounts`; `data` and
`api_db` use nothing above them.

## Data model

Two SQLite files that no query joins, described in
[v2/docs/design.md](../v2/docs/design.md#data): `course-db.sqlite`, the
course data, owned by course-db and replaced by new releases, and
`api.sqlite`, the accounts, owned by this server.

## Representations

| Concept | Table | Server type | Wire message |
| --- | --- | --- | --- |
| Account | `accounts`, with `personal_accounts` or `site_accounts` | `accounts::Account` (signed in), `accounts::Caller` (by token) | none, pages only |
| Token | `api_tokens`, the hash and a 4-character hint | `accounts::Token` (a new value), `accounts::ApiToken` (as listed), `accounts::TokenName`, `accounts::TokenId` | none, pages only |
| Course, offering, subject, instructor, term, grades | course-db's tables | `data::queries` types (`courses::Course`, `offerings::Offering`, `grades::CourseGrades`, ...) | `madgrades.v2.*` messages, converted in `services/` |
| Resource name | none | `services::names` (`CourseName`, `CourseOfferingName`, `CourseParent`, ...) | the requests' `name`, `parent` and `names` strings |
| List and search request | none | `data::queries::ListRequest`, `data::search::SearchRequest` | `page_size`, `page_token`, `skip`, `order_by`, `filter`, `query` |
| Course data's version | `course-db/<tag>.sqlite` | `data::Database::version` | `Version.data_version` |
| Build revision | none | `services::version::BUILD_REVISION`, `MADGRADES_BUILD_REVISION` at compile time | `Version.build_revision` |

## Shared mechanisms

| Concern | Where |
| --- | --- |
| API errors | `tonic::Status` with AIP-193 codes: `services::status` maps `data::Error`, and `services::names` rejects bad names. |
| Token check | `accounts::require_token`, a layer over the whole router. |
| Rate limits | `limits::rate_limit`, a layer after the token check. |
| Response cache | `cache::ResponseCache`, keyed on the data's version, through `services::respond`. |
| Errors shown to people | the pages' `error_page`. |

## Identity and authorization

A call's identity is its API token, from the `authorization: Bearer` header,
checked against hashes in `api.sqlite`. Every service method needs one
except `VersionService` and reflection. The site key works only from its
origin. The pages' identity is a signed cookie set by GitHub sign-in.

## Invariants

- The server never writes `course-db.sqlite`.
- A token is stored only as its SHA-256 hash.
- `api.sqlite` changes only through migrations, applied at startup.
- An account's kind decides which table has its details, and the database
  rejects details of the other kind.
