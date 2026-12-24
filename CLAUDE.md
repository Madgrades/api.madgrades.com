# api.madgrades.com repo rules for coding agents

The Madgrades API: v2 in Rust (gRPC and gRPC-Web) in front of the v1 Rails app.

These rules exist so a fix lands in the shared mechanism, not in one place
while the same thing is done differently elsewhere. Read
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) before changing how data
flows. Area rules in `.claude/rules/` load when you touch those files.
Hooks in `.claude/settings.json` run the fast checks when you stop and block
edits to generated code and merged migrations. `AGENTS.md` is a symlink to
this file, for agents that read that name.

## Layout
- `v1/`: the Rails app that serves the `/v1` API today. Maintenance only;
  v2 replaces it.
- `v2/`: the Rust server (gRPC and gRPC-Web, the sign-in pages, the docs),
  which forwards `/v1` to the Rails app. Its design is
  [v2/docs/design.md](v2/docs/design.md), the source of truth for how it
  works.
- `v2/proto/`: the API's `.proto` files and `descriptor.binpb`, the
  descriptor set built from them. The build reads the descriptor set, so it
  is committed; rebuild it with `buf build` (v2/CONTRIBUTING.md), never by
  hand.
- `v2/migrations/`: `api.sqlite`'s numbered migrations. A merged one is
  never edited; add the next number.
- `.devcontainer/`, `.github/`, `scripts/dev/`: dev containers, CI and
  issue templates, worktree scripts.

## Environments
There are two: local and production. No staging.
- Local: `cd v2 && cargo run` (v2/CONTRIBUTING.md has the configuration). Tests
  run on the same hermetic stack (docs/TESTING.md). Nothing local reaches
  production.
- Production: the stack in Madgrades/dockerfiles, run with Docker
  Compose. The public beta runs its own api-v2 from the same repo. Deploy
  steps: [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md).
- Where the API is hosted (server addresses and names, providers,
  locations) stays out of this public repo, its issues and its PRs.
- No destructive SQL against production: it holds real users' data. Never
  delete users' data to simplify a change; propose a non-destructive way.
- Each worktree uses its own build output for test runs you report on.
  `scripts/dev/agent-worktree.sh` makes a worktree and prunes idle ones.

## Language rules
- rust: `.claude/rules/rust.md` (loads when you touch those files)
- proto: `.claude/rules/proto.md` (loads when you touch those files)
- sql: `.claude/rules/sql.md` and the SQL style guide,
  [v2/docs/sql-style.md](v2/docs/sql-style.md): every query follows it and
  CI lints `.sql` files with sqlfluff (owner, 2026-12-11)

## Tracking work
- GitHub issues on `Madgrades/api.madgrades.com` are the only tracker: bugs, tasks,
  owner requests and ideas. No to-do lists or backlogs in the repo.
- Every task the owner asks for gets an issue before work starts. Comment
  progress and outcomes there; reference it from branches and commits
  (`Fixes #N`, `Refs #N`).
- Issue type: exactly one of Bug, Task or Feature. Labels: one or more
  `area:`, one priority, a severity for bugs, kind labels as needed, one
  `agent:` worker label. `.github/labels.tsv` lists them all.
- Priority is the commitment: `P0` drop everything (bugs within a day),
  `P1` next (bugs within a week), `P2` and `P3` are backlog, not committed.
  Severity says how bad: `S0` data exposure, account takeover, data loss or
  down for everyone; `S1` serious harm to some users or a core flow broken;
  `S2` limited harm or a workaround; `S3` minor.
- Ideas are Feature issues labeled `idea` and `needs decision`. Not
  committed; they need requirements and the owner's go first. Agents never
  pick up an `idea` issue.
- Anything that needs a human decision is a `needs decision` issue assigned
  to the owner with a recommendation in the body.
- Close an issue when the PR that fixes it merges. An issue that needs an
  owner step after the merge stays open with that step written on it.
- Only pick up issues labeled for you, or unlabeled ones handed to you.
- Never sit waiting. When blocked, comment what it waits on (label
  `waiting on owner` only when the owner must act) and start the next issue.

## Autonomy
- Decide technical calls yourself (libraries, architecture, tooling,
  schema, tests): research current authoritative sources, decide, record the
  decision and sources on the issue and in `docs/DECISIONS.md`, proceed.
- Bring to the owner only: anything that costs real money, anything that
  touches users' data, production writes outside a deploy, and steps only
  they can do. Assign the issue, label it `waiting on owner`, write one
  comment with exactly what to do and the direct link, and move on.
- Run read-only production checks yourself. Never ask the owner to check
  something you can check.
- When the owner states a rule, write it into this file or the right doc in
  the same turn, with the date. Nothing lives only in a scratchpad or local
  memory.

## Secrets
- Production secrets live in the `.env` file next to the Compose file on
  the server; [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md#secrets) lists them.
  CI's secrets live in GitHub Actions secrets.
- Never commit, print or paste a secret, and never keep the only copy in a
  file. Local copies (`.env*`, keys) are gitignored and agents do not read
  them.

## Owner decisions (2026-12-07)
- v2 is Rust, in this repo next to v1. The API is gRPC and gRPC-Web, not
  REST/JSON. Google's AIPs and libraries are preferred.
- Storage is SQLite, through sqlx: `course-db.sqlite` (read-only, from
  course-db's releases) and `api.sqlite` (accounts).
- Configuration is textproto; data files are CSV.
- Design docs describe the current design only: no history, no plan steps.
- v2 keeps its features (course data updates, the response cache,
  backups) and grows where code is useful; its size is not a goal by
  itself. No duplicated code: extend the shared mechanism instead of
  copying it per resource or per caller.

## File organization
- Every file has one clear purpose and is named for what it is.
- Folders group by feature, about 5 to 10 entries, no more than about 12.
  Tests sit next to the code; e2e specs group by user journey.
- About 600 lines per file is a soft limit; split along real seams.
- Before adding, moving or splitting a file, follow the `code-organization`
  skill.

## Code rules
- Make invalid states unrepresentable at every layer: sum types per variant,
  optional only for real absence, an unspecified zero enum value, no
  sentinels or boolean combinations, CHECK constraints and foreign keys in
  the database. Parse input into these types once, at the boundary.
- One shape per layer: a table, one server struct, the wire message, one
  client model, one conversion at each boundary. Persisted or configured
  data uses a schema with stable field ids, not ad-hoc JSON.
- Prefer pure functions. Effects (I/O, database, network, UI, clocks) stay
  at the edges.
- Deliver what was asked. No unrequested refactors, no defensive code for
  cases that cannot happen, no helpers with one caller. If a test seems
  wrong, say so instead of changing it.
- Readable code; comments explain why in 1 to 3 sentences.
- No panics or unwraps outside tests; return an error. Never swallow an
  error with `|| true` or an empty catch.
- One user action is one request and one transaction.
- One identity per person; everything derived from "me" follows sign-in and
  sign-out without a reload.
- Anything that costs money per call goes through the rate limiter and quota.
- Every new RPC has authorization tests.
- API changes are additive; database changes follow expand and contract.
- No old-client compatibility code while in beta: raise the minimum client
  version instead, after the new build is live.
- No new dependency without saying why in the commit body.
- No em-dashes, including in commit messages, issues and PRs.

## Before you say "done"
`scripts/dev/check.sh` runs the fast checks in `.claude/fast-checks` for what
the branch changed; the Stop hook runs it too. They include the repo's
conventions (file length, names, em-dashes, pinned actions, secret files;
exceptions in `scripts/dev/conventions-allow.txt`) and what `.bootstrap`
says this repo must have.

Run only the checks relevant to the change: the typecheck, the unit tests
near what changed and one or two e2e specs that cover it. CI runs the rest;
fix forward if it goes red. How to run each kind of test is in
[docs/TESTING.md](docs/TESTING.md).
- Rust, from `v2/`: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test` (use `-j8` on a shared machine).
- Proto, from `v2/proto/`: `buf lint`, `buf breaking --against '../../.git#branch=origin/main,subdir=v2/proto'`, then rebuild `descriptor.binpb` and run api-linter (v2/CONTRIBUTING.md).
- Tests never create accounts in production. A check that must run against
  production signs in as one dedicated test account it reuses.
- Every real input sample in the repo has a golden checked through the whole
  path (recorded input, server, wire, client conversion).
- When main goes red, the change that broke it is fixed first.
- State exactly what was verified and what was not. "Committed" is not
  "deployed".

## Merging and branches
- Work in your own worktree and branch. Once the local checks pass, queue
  your own PR with `gh pr merge --auto --squash`. Main has a merge queue
  (2026-12-11): it tests each PR on top of main and the PRs ahead of it,
  then merges when Build Docker image and publish, Rust, Budget, Protos
  and Docker image are green, so a branch need not be up to date first.
  The squash commit takes the PR's title and body, so write them as the
  commit message. Never merge around the queue or with a red check. If
  `gh pr merge --auto` can't queue it, the GraphQL `enqueuePullRequest`
  mutation does.
- The Budget check is a target to meet, not a number to raise. When a
  call goes over its time budget, make the call faster; a budget is only
  lowered, when the issue it names is fixed (docs/TESTING.md, "Time
  budget").
- Never force-push. To catch up or fix a conflict, merge `origin/main` into
  the branch, fix it, rerun the checks. Never push to main directly.
- Dependabot PRs are merged once CI is green (owner, 2026-12-07). Other
  people's PRs are the owner's call.
- When everything is done the repo has 1 branch (`main`) and 0 open PRs. A
  branch with no PR for about 3 hours gets a PR or is deleted. Remove a
  worktree when its PR merges.

## Deploying
- Merging to main is shipping: production picks up the new image by itself
  ([docs/DEPLOYMENT.md](docs/DEPLOYMENT.md#deploying)). API changes are
  additive, so a change can merge as soon as it is ready.
- A release must be undoable: each migration says the oldest server that can
  run after it (v2/CONTRIBUTING.md).
- Deploy the server before client code that depends on it.
- After each deploy, confirm the live build with `GetVersion`'s
  `build_revision` (or the site's `/version.json`, `apiRevision`), then
  verify reported fixes on the live system yourself.

## CI
- The repo is public, so GitHub-hosted runners are free. Every PR runs CI.
- Docs-only changes run no CI.

## Commits
- Follow [CONTRIBUTING.md](CONTRIBUTING.md): imperative summary line, a body
  that says what and why, a handful of commits per logical change.
- Commit and PR text describes the change only: what and why, never the
  conversation, agents or plans behind it (owner, 2026-12-07).
- Issues, PRs and commits state the need or the change directly ("Deploys
  should be pulled by the server"), never who asked for it ("the owner
  wants") (2026-12-08).
- Generated output, `.env*` and keys stay out of git.
- No `Co-Authored-By` lines for coding agents in commits (owner, 2026-12-08).
