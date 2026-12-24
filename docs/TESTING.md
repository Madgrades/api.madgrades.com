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
| Time budget | a method slower than its budget on real data, uncached | see [Time budget](#time-budget) | CI's Budget job, every PR |
| Search parity | v2's search matching what course-db's does | `cd v2 && cargo test data::search` | every PR |
| Typo suite | a typo losing the course it names | see [Typo suite](#typo-suite) | CI's Budget job, every PR |
| Ranking suite | broad searches leading with courses not taught lately, an old course's title or code losing it | see [Typo suite](#typo-suite) | CI's Budget job, every PR |
| Coverage floor | untested code | `cd v2 && cargo llvm-cov --fail-under-lines 90` | every PR |
| Site end-to-end | a change that breaks a madgrades.com page | madgrades.com's `npm run e2e:hermetic` with `E2E_API_IMAGE` set to a local image (see [CI](#ci)) | CI's Docker image job, every PR and main |

## Time budget

Every method should be fast without the response cache: a page on
madgrades.com makes several calls, and the production server is about 10
times slower than a dev machine. `services::budget` calls every method over
gRPC against a real course-db release, at the worst inputs the release has
(the course with the most offerings and grade reports, the offering with the
most sections, the instructor with the most teachings, the largest subject,
each explore order and filter, broad searches), and fails when the fastest
of a call's 9 uncached runs, scaled to the machine, is over its budget.
It prints each call's fastest, median and slowest run and its budget.

Two things keep it from failing on the runner rather than the change
(2026-12-11, when "comp sci 300" measured 10 to 33 ms on one commit):
- The fastest run is checked, not the median: a shared runner only adds
  time, while a real slowdown moves every run.
- Hosted runners differ in speed by up to 1.75 times. The test first times
  a fixed sort of a million numbers, unrelated to the server, and divides
  every call's time by how much slower that was than on the runners the
  budgets were set on (`CALIBRATION_MS`). Across four runners the slowest
  call measured 145 to 228 ms and 12.9 to 13.4 ms once divided. On a
  machine much faster or slower than a runner, the budgets still mean
  runner time.

The fixture is too small to time, so the test is ignored unless asked for.
CI's Budget job downloads the latest release, caches it by tag, and runs it in
a release build. To run it yourself, download a release
(`gh release download -R Madgrades/madgrades-course-db -p course-db.sqlite.gz`,
then `gunzip`) and, from `v2/`:

```sh
MADGRADES_BUDGET_DB=/path/to/course-db.sqlite cargo test --release --lib services::budget -- --ignored --nocapture
```

Budgets are times on a GitHub-hosted runner. Calibrated on
2026-12-08 against release `db-2026-12-08-9ff0049`: a runner takes about the
same as a dev machine for small calls and 1.5 to 2 times as long for the
large lists, and the production server is about 10 times slower than a dev
machine, so about 6 times a runner. The default budget, 10 ms, is about 60 ms
on the production server. The calls over it today have their own budgets in
`services::budget`, about 1.5 times what they take on a runner, each with the
issue that would bring it down; lower one when its issue is fixed.

A budget is a target to meet, never a number to raise so CI passes. A call
near or over its budget is a call to speed up (an index, less work per row,
a cache), since every page on madgrades.com waits on it.

It times the gRPC call on localhost, so it doesn't include the network
between madgrades.com and the API, or the token check's write of when a token
was last used, which happens once a minute off the request's path.

## Typo suite

`data::search::typo_suite` searches a real release for madgrades.com's home
search examples (`v2/tests/fixtures/search-examples.csv`, copied from the
site's `search-examples.ts`, plus searches that once ranked badly, such as
"gen ed social"), each with a letter missing, doubled, swapped
with its neighbor and changed to a neighboring key in each word of 4 or more
letters, and the usual ways of writing subjects ("cs 300", "compsci 300",
"psych 202"). It prints how many find their course first and in the top 3,
and the misses, and fails if fewer than 90% are in the top 3. Like the time
budget, it's ignored unless asked for, and CI's Budget job runs it:

```sh
MADGRADES_BUDGET_DB=/path/to/course-db.sqlite cargo test --release --lib data::search::typo_suite -- --ignored --nocapture
```

When the site's examples change, copy them into the CSV, keeping the added searches.

`data::search::ranking_suite` runs the same way on the same release: the
first 10 courses of searches students make ("comp sci", "comp sci 300",
"math", "psych", "calculus", "machine learning", "statistics") must all have
been taught in the last 3 academic years, and searches that name an old course by its title ("using
computers") or its subject and number ("comp sci 132") must find it first:

```sh
MADGRADES_BUDGET_DB=/path/to/course-db.sqlite cargo test --release --lib data::search::ranking_suite -- --ignored --nocapture
```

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
and the Docker image build. The Docker image job then runs madgrades.com's
Playwright suite (its main branch, desktop and Pixel 7) against the image it
built: the site's `npm run e2e:hermetic` with `E2E_API_IMAGE` set to the
image, serving the site's committed course-db fixture (madgrades.com
`v2/e2e/fixture/`) with `no_updates`, so nothing calls staging, production
or GitHub's releases. A failure uploads the `site-playwright-report`
artifact. To run it locally: `docker build -t madgrades-api-v2:e2e v2`, then
in a madgrades.com checkout's `v2/`, `npm ci && npm run build &&
E2E_API_IMAGE=madgrades-api-v2:e2e npm run e2e:hermetic`.

`.github/workflows/audit.yml` runs `cargo audit` on `v2/Cargo.lock` daily and
when it changes. It is never a required check, so a new advisory cannot stop
unrelated merges. Nothing audits v1's `Gemfile.lock`.

A change the site has to follow (a renamed field, a newer `mv_schema` the
site's fixture lacks) fails it until the site catches up: refresh the
fixture or change the site first (madgrades.com docs/TESTING.md, "The
fixture"), then rerun. Read a failed run with
`gh run view --job <id> --log-failed`.
