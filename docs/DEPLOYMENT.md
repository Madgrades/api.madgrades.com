# Deploying api.madgrades.com

## Environments

- Local: `cd v2 && cargo run`.
- Production: the stack in Madgrades/dockerfiles, run with Docker
  Compose: api-v2, which forwards `/v1` to v1's Rails app with MariaDB and
  Elasticsearch.

No staging. The public beta runs its own api-v2 from the same repo,
pinned by digest in `compose.beta.yml`; a new api-v2 runs there before
production (`compose.production.yml`). Hosting runbooks are private, and
where the API is hosted stays out of this public repo.

## Secrets

Production's secrets live in the `.env` file next to the Compose file on
the server, readable only by its user. Never commit them, paste them into
chats or logs, or keep the only copy in a file.

| Secret | Read by |
| --- | --- |
| `GITHUB_KEY`, `GITHUB_SECRET` | v1, GitHub sign-in (v2 reuses the same OAuth app) |
| `SECRET_KEY_BASE` | v1, Rails sessions |
| `MYSQL_*` | v1 and MariaDB |
| `MADGRADES_GITHUB_CLIENT_SECRET` | v2, GitHub sign-in: the same value as `GITHUB_SECRET` (to add with v2) |
| `MADGRADES_COOKIE_KEY` | v2, its cookies (to add with v2) |
| `MADGRADES_GITHUB_TOKEN` | v2, checking course-db's releases with a higher rate limit (optional, to add with v2) |
| `MADGRADES_CHECK_KEY` | v2, telling our automated checks' calls through the site from visitors' (optional) |

## Configuration

v2 reads its configuration from a textproto file, which the Compose stack
mounts into its container and names with `MADGRADES_CONFIG`. It holds no
secrets, so it lives in the Madgrades/dockerfiles repo;
[v2/config/example.textproto](../v2/config/example.textproto) is a starting
point, and [v2/CONTRIBUTING.md](../v2/CONTRIBUTING.md#configuration) lists
the fields. Only the secrets above go in `.env`; v2 refuses to start while one of the `MADGRADES_*` variables the file replaced is set. Without a mounted file, the
image runs with `v2/config/docker.textproto`: no sign-in, backups or `/v1`.

## Deploying

Merging here publishes an image; it deploys nothing. Each host's deployer
pulls Madgrades/dockerfiles' `main` and rolls out whatever it pins, so a
deploy is a pull request there (its README, "Deploying"):

1. Wait for this repo's `v2` workflow on the merge commit (not v1's "Build
   and Publish", which finishes earlier) and take the image digest it
   pushed. Check the image was built after the merge
   (`docker buildx imagetools inspect <image>@<digest>`).
2. Open a PR moving api-v2's digest in `compose.beta.yml`. Once it is live
   and the checks below pass, open one copying the pin to
   `compose.production.yml`.
3. Confirm each environment serves the commit: `GetVersion`'s
   `build_revision`, or `apiRevision` in the site's `/version.json`.

API changes are additive and `/v1` keeps working, so a new api-v2 can go
to production whenever it is ready; no batching.

- Deploy the server before client code that depends on it.
- `api.sqlite`'s migrations run when v2 starts.
- Deploys replace v2 without dropping a request: Madgrades/dockerfiles'
  `deploy/rollout.sh` starts the new container beside the old one, waits
  for the image's healthcheck (`madgrades-api healthcheck`), then stops the
  old one, which finishes its requests in flight. For a moment both serve,
  sharing the data volume.
- After a deploy, verify on the live system.

## Rolling back

Revert the pin on Madgrades/dockerfiles' main: the image's for code,
`MADGRADES_COURSE_DB_RELEASE` for data. The deployer rolls it out without
dropping a request. A plain `docker compose up -d` stops the old container
first, so v2 serves nothing until the new one has its release open.

## Database backups

v2 backs `api.sqlite` up when it starts and daily, to its configuration's `backups.dir`.
`course-db.sqlite` needs none: it's a public release. v1's MariaDB backups are
not documented yet.

## Versions

v2's image is `ghcr.io/madgrades/api-v2`, published from `main` as `latest`
and `sha-<commit>`; the Compose stack pins it by digest. The data's version
is course-db's release tag, returned by `VersionService.GetVersion` as
`data_version`; the same call's `build_revision` is the commit the image
was built from (`MADGRADES_BUILD_REVISION`, set by the `v2` workflow, and
empty for a local build). Check both after a deploy instead of trusting
the pin.

Each environment can pin its data too: `MADGRADES_COURSE_DB_RELEASE` in
Madgrades/dockerfiles' `compose.<environment>.yml` names the course-db
release v2 serves there, and v2 serves no other. Changing the pin is a
deploy: the deployer starts a new v2 beside the old one, which keeps
serving until the new one has the pinned release open and is healthy.
Rolling data back is reverting that pin. Without the variable, v2 serves
the release GitHub marks as course-db's latest. course-db publishes each
release as not the latest and marks it the latest once production pins it,
so unsetting the pin serves what production serves, not the newest
release.

## Monitoring and alerts

Logs go to Docker's logs on the server. Monitoring and alerts are not set up yet.
