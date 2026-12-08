# Decisions

Technical and product calls, newest last. Each entry: the decision, the
reasons, the sources, who made it and when, and the issue. Reverting one is
a new entry, not an edit.

## Stack

- **v2 in Rust, in this repo next to v1** (owner, 2026-12-07). Why: the
  bootstrap default for a backend; one small binary that replaces v1's Rails,
  MariaDB and Elasticsearch. v1 stays in `v1/` until v2 replaces it.
- **gRPC and gRPC-Web with tonic, not REST/JSON** (owner, 2026-12-07). Why:
  the bootstrap default contract, one typed contract for madgrades.com and
  other clients, docs generated from the protos. Alternatives considered:
  REST with OpenAPI, rejected by the owner.
- **SQLite, not Postgres** (owner, 2026-12-07). Why: the course data is a
  read-only file course-db publishes as a release, and accounts are a few
  small tables, so a database server is cost and upkeep with no benefit. One
  server process owns both files. Bootstrap allows SQLite for this shape.
- **sqlx for SQL** (owner, 2026-12-07). Why: the bootstrap default; queries
  are checked against the schema at compile time, with the offline cache
  committed.
- **One VPS with Docker Compose, not Cloud Run** (2026-12-07). Why: the
  server keeps `api.sqlite` on local disk and holds rate-limit buckets in
  memory, so it runs as one long-lived instance; the VPS already runs v1.
  The deployment design is in [DEPLOYMENT.md](DEPLOYMENT.md).

## Engineering

- **Configuration from environment variables, for now** (2026-12-07). The
  owner's rule is textproto for configuration; v2 reads a handful of
  variables today; moving to a textproto file is #126.

## Product

- **The site key and per-address limits** (owner, 2026-12-07). madgrades.com's
  key is public, allowed only from its origin and limited per client
  address, generously for campus networks; the site shows "Slow down" and
  retries. Details in [v2/docs/design.md](../v2/docs/design.md#the-site-key).
- **v1 accounts and tokens are imported** (owner, 2026-12-07), so existing
  keys keep working on v2.
