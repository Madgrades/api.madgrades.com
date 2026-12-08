# Testing

Everything runs locally and in CI against throwaway files. No test talks to
production or to GitHub.

## Kinds of test

| Kind | What it catches | Command | Runs |
| --- | --- | --- | --- |
| Unit | logic in each module | `cd v2 && cargo test --lib` | local, every PR |
| Database | SQL, constraints, migrations | `cd v2 && cargo test` (in-memory and temporary SQLite files) | local, every PR |
| API and handler | the token check and limits per method, conversions | `cd v2 && cargo test --test it -- api:: limits::` | local, every PR |
| Contract | breaking clients | `buf lint`, `api-linter`, `buf breaking`, descriptor freshness | every PR |
| External service goldens | parsing GitHub's responses, course-db's data | `cd v2 && cargo test` with `tests/fixtures/` | every PR |
| Statement counts | N+1 reads: a page or batch running a statement per item | `cd v2 && cargo test statement_counts` | local, every PR |
| Search parity | v2's search ranking the same as course-db's | `cd v2 && cargo test data::search` | every PR |
| Coverage floor | untested code | `cd v2 && cargo llvm-cov --fail-under-lines 90` | every PR |

## The hermetic stack

There's nothing to start: tests use in-memory or temporary SQLite files, an
in-process server on a random port, and fake GitHub and v1 servers in the
test.

## Goldens

`v2/tests/fixtures/course-db.sql` is a small slice of a real course-db
release, cut by `tests/fixtures/make-course-db.py`; rerun it against a new
release's `course-db.sqlite` to refresh it.

## Flakes

Find the cause with repeat runs and wait on the real condition. No added
retries. A known broken test is marked `#[ignore]` with a reason and an
issue.

## Production checks

Read-only. Never create accounts or data in production.

## CI

`.github/workflows/v2.yml` runs on every PR that touches `v2/`: Rust (fmt,
clippy, tests with coverage), Protos (lint, breaking, descriptor freshness)
and the Docker image build. Read a failed run with
`gh run view --job <id> --log-failed`.
