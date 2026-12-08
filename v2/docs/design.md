# Design

The Madgrades API's second version: a Rust server that serves [madgrades-course-db](https://github.com/Madgrades/madgrades-course-db)'s database as the v2 API, over gRPC, and the site at api.madgrades.com where people sign in and manage their API tokens. It's one small binary with no database server or search server to run.

## Data

The server reads two SQLite files, kept apart because they have different owners and lifecycles:

- **`course-db.sqlite`**, the course data, from course-db's latest release. It's public and reproducible, so it's never backed up, and the server opens it read-only, with `trusted_schema` off since the file is downloaded, and never writes to it.
- **`api.sqlite`**, the API's own state: accounts and their tokens today, and anything else the API writes later. It's private, written by the server, backed up with `VACUUM INTO` a temporary file that's then renamed, when the server starts and every day after, and changed only through numbered migrations the server applies at startup. Its tables are `STRICT`, with foreign keys on: `accounts` has what every account has, its kind and rate limit, and each kind's details are in its own table, `personal_accounts` or `site_accounts`, which can only refer to an account of that kind. An account's tokens are rows of `api_tokens`, at most 10 per account, which a check in the insert and a trigger both enforce; the older `tokens` table, which held one token per account, is no longer read or written. An account's ID is a UUIDv7 the server makes, stored as its 16 bytes, so IDs don't reveal how many accounts there are and new rows go at the end of the index, and times are `INTEGER` Unix milliseconds. Check constraints keep IDs at 16 bytes and times at or after 1970, and the server reads them into its own ID and timestamp types.

No query joins the two. A request checks its token against `api.sqlite`, then reads from `course-db.sqlite`.

### Updates

The server keeps course-db's releases in its data directory, the configuration's `course_data.dir`, as `course-db/<tag>.sqlite`. When it starts, it serves the newest release there, or downloads the latest if there's none, and then checks course-db's releases every hour, or as often as `course_data.update_interval` says, with a GitHub token for a higher rate limit if `MADGRADES_GITHUB_TOKEN` is set. When there's a new one, it downloads it, at most 512 MB gzipped and 4 GB gunzipped (a release is about 110 MB and 410 MB) within 15 minutes, checks that it passes `PRAGMA quick_check`, opens and has the expected tables, and swaps it in: new requests read the new file, and requests in flight finish on the old one. The release tag is the data's version, returned by `VersionService.GetVersion`.

When it starts with a release on disk, as on every restart, the server opens it before it accepts a connection, so its first call already has data; calls that arrive meanwhile wait in the listen backlog rather than fail. That lets a deploy start the new server beside the old one and move traffic to it without an error. Without a release on disk, the server takes calls as soon as it starts, such as while a fresh server downloads its first. Until one opens, every method that reads the data, `GetVersion` included, returns `UNAVAILABLE` with a message to try again in a minute, and the server retries the download every minute. A request that doesn't parse is still `INVALID_ARGUMENT`, since that doesn't depend on the data.

`GET /healthz` answers 200 once the server has a release and 503 before. The `madgrades-api healthcheck` command asks it on the loopback address of the configured port, for `base_uri`'s host, and exits with an error unless it's 200; the image's `HEALTHCHECK` runs it, since the image has no shell or HTTP client. Deploys wait for a new container to be healthy before they stop the old one. On `SIGTERM` the server stops accepting connections and finishes the requests in flight before it exits.

Responses only change when the data does, so the server caches each method's responses in memory, keyed on the method, the encoded request and the version of the release that answered it, up to a fixed size, and clears the cache when the version changes. Errors aren't cached.

## API

The API is defined in Protocol Buffers, in `v2/proto/`, following Google's [API Improvement Proposals](https://aip.dev). The `.proto` files are the API's reference: their comments become the [docs](#docs), madgrades.com generates its client from them, and CI checks them with `buf lint`, Google's `api-linter` and `buf breaking`, so a change that would break clients fails before it merges.

It's served with three protocols for the same methods at the same paths, on the same port as the pages: [gRPC](https://grpc.io), [gRPC-Web](https://github.com/grpc/grpc-web), and the [Connect protocol](https://connectrpc.com/docs/protocol/)'s unary calls, which are plain HTTP: a `POST` of the request as JSON (`application/json`) or binary protobuf (`application/proto`) to `/{package}.{Service}/{Method}`, answered with the response message, or a `GET` with the request in the `message` query parameter, which every method takes since every method only reads. So `curl` and any HTTP client call the API with JSON and no generated code, as v1's clients did. madgrades.com calls it with a client generated from the `.proto` files by [protobuf-es](https://github.com/bufbuild/protobuf-es) and [connect-es](https://github.com/connectrpc/connect-es). Other clients use any Connect, gRPC or gRPC-Web library, or `grpcurl` locally; the server supports gRPC reflection so those need no `.proto` files. There's no REST transcoding, so the methods have no `google.api.http` annotations, and api-linter's rule that asks for them is off.

A Connect call is translated to a gRPC call in front of the rest of the stack (`services::connect`), so it passes the same token check, rate limits, response cache and services, and its gRPC response is translated back: the message, or Connect's error, an HTTP status for the code and a JSON body such as `{"code": "not_found", "message": "courses/x doesn't exist."}`, with the response's other headers, such as `retry-after`. JSON is converted to and from protobuf with the descriptor set by prost-reflect, in the canonical proto3 JSON mapping: lowerCamelCase field names (requests may use the `.proto` names), 64-bit integers as strings, enums by name, defaults left out, and unknown request fields ignored, as in protobuf. A request takes `Connect-Protocol-Version: 1` or none, and only uncompressed messages. A JSON response costs one more decode and encode of the message: about 0.6 ms for `GetCourseGrades`' 72 KB of JSON, against about 0.5 ms for the whole cached call in protobuf and about 4 ms uncached.

Browsers on any origin may call the services (`services::cors`): preflights for `/madgrades.v2.*` are answered before the token check, with `Access-Control-Allow-Origin: *`, `GET` and `POST`, Connect's and gRPC-Web's request headers, `authorization` and `madgrades-page`, and responses expose `grpc-status`, `grpc-message` and `retry-after`. There are no credentials: a call's token is in a header, never a cookie, so allowing an origin lends it nothing, and the site key stays bound to its origin by the token check. The pages, the sign-in routes and `/v1` get no CORS headers. Errors follow [AIP-193](https://aip.dev/193): a gRPC status with the canonical code and a message:

- `INVALID_ARGUMENT` for a request that doesn't parse: a missing or malformed resource name, a `filter` or `order_by` the method doesn't take, a `filter` with more than 10 restrictions or a field twice, a `page_token` the server didn't return or returned for a request with another parent, `filter`, `order_by` or `query`, a negative `page_size` or `skip`, a `skip` that takes the offset past 1,000,000, a search `query` that's empty, longer than 200 bytes or has more than 10 different words, or a BatchGet with no names or more than 100.
- `NOT_FOUND` for a resource that doesn't exist, with its name in the message, such as `courses/x doesn't exist.`
- `UNAVAILABLE` before the server has any course data.
- `DEADLINE_EXCEEDED` when a query runs longer than 2 seconds, which SQLite then stops, or a method longer than 10. Real requests take milliseconds; these bound what a crafted one costs. It isn't `RESOURCE_EXHAUSTED`, which clients read as a rate limit to wait out.
- `OUT_OF_RANGE` for a request message over 64 KB, which no method needs.
- `INTERNAL` when reading the data fails. The server logs the error, and the message says only that the request failed.
- `UNAUTHENTICATED`, `PERMISSION_DENIED` and `RESOURCE_EXHAUSTED` from the token check and the rate limits, below.

A request is parsed once, as it arrives: its names into the IDs they name, and a List's `page_size`, `page_token`, `skip`, `order_by` and `filter` into typed values, whose fields the resource then checks against the ones it has.

### Resources

- `subjects/{subject}`: a subject by its code, e.g. `subjects/266`.
- `instructors/{instructor}`: an instructor by their ID.
- `courses/{course}`: a course across terms, with its subjects, number, titles and legacy IDs.
- `courses/{course}/offerings/{offering}`: a course in one term, with its sections, meetings and instructors. The parent `courses/-` lists every course's offerings.
- `terms/{term}`: a term by its code, e.g. `terms/1252`.

Each has the standard Get and List methods, and instructors also have BatchGet, so a page can get a course offering's instructors in one request, up to 100 at a time, in the order asked for; if any doesn't exist, the whole call is `NOT_FOUND`. Resources refer to each other by resource name, such as a course's `subjects`. List methods page with `page_size`, 50 by default and at most 100, and `page_token`, an opaque token that holds the next page's offset, at most 1,000,000, and a digest of the request's other fields, so it pages only the request it came from; searches page the same way. `skip` ([AIP-158](https://aip.dev/158)) passes over that many items after the token's offset, or from the start without one, so a client can open a deep page in one call; the next token continues after the page it returned. A page's query picks the page's IDs first, reading only what its conditions and order need, and then reads those rows, so the rows an offset passes over cost only their sort keys. They return the `total_size` of the items that match, sort with `order_by` (such as `gpa desc`, `graded desc` or `average_graded desc` for the explore pages, which courses, subjects and instructors carry as `gpa`, `graded` and `grade_reports`), and take a `filter` in a small subset of [AIP-160](https://aip.dev/160), up to 10 restrictions joined by `AND`, each on a different field or in one parenthesized group of a field's restrictions joined by `OR`, such as `(subjects:"subjects/266" OR subjects:"subjects/600")`, since v1 matched any of several subjects or instructors: equality on a resource's fields, `:` on its repeated ones, such as `subjects:"subjects/266"` or a course's `instructors`, who taught any of its sections, `:` on an instructor's `subjects`, the subjects of the courses they taught a section of, and, for courses, subjects and instructors, `>=` on `graded` and `average_graded`, so the explore pages can leave out those with few grades. `average_graded` is A to F grades per grade report, as v1's `min_count_avg` was; course-db doesn't store it, so it's `graded` divided by `grade_reports`.

Grades are singletons under the resource they describe: `courses/{course}/grades`, `courses/{course}/offerings/{offering}/grades` and `instructors/{instructor}/grades`. Each has the totals and the distribution by term, section and instructor, with offerings newest term first and instructors most graded first. Their names have the current IDs, even when the request used legacy ones. Counts are `int32`, which holds the largest totals many times over.

### Page methods

Each madgrades.com page gets one method that returns its view model: everything the page renders, shaped as it renders it, so the site makes one call and renders without processing data (its Node process has one thread for CPU work). The resource methods above stay the stable, AIP-compliant API for everyone; page methods are the site's backend-for-frontend.

- **One per page, on the resource the page is about.** `CoursePageService.ShowCoursePage` takes a course's `name`, an optional `selection` (an instructor, a term or both), and an optional `compare_course` with its own `compare_selection`, and returns `ShowCoursePageResponse`: each course with its header fields, the selection it applied (an instructor without grade rows in the course, or a term the selection has no grades in, is dropped, so a stale link shows the rest), the cumulative and selected A to F counts, the selection's first and last terms, the instructor and term pickers' choices in display order, and the GPA series. It's an [AIP-136](https://aip.dev/136) custom method: a standard Get may have no fields but `name` ([AIP-131](https://aip.dev/131), api-linter's `core::0131::request-unknown-fields`), and the selection isn't a resource, so a singleton (`courses/{course}/page`, [AIP-156](https://aip.dev/156)) would need one name per selection. Its verb is `Show` rather than `Get`, because api-linter lints every `Get…` method as a standard Get. buf lint and api-linter pass without suppressions.
- **Site key only.** The page services are their own services, under `SITE_ONLY_PREFIXES` in `accounts/auth.rs`, which answers any other caller `PERMISSION_DENIED`. Their messages are versioned with the site and change with its pages; `buf breaking` still runs on them, so a change that breaks the deployed site is visible.
- **Fan-out in Rust.** A page method resolves the IDs it's given, then runs its reads at once (`tokio::try_join!`), and does all shaping and sorting before it answers. Its responses are cached like any method's.
- **Read from materialized views.** A page method reads course-db's `mv_*` tables ([below](#materialized-views)), each read a primary key lookup or one key-prefix range.

Next pages, the same way: `instructors/*` (instructor, instructor by course and by term views), the explore lists (per-instructor and per-subject filtered lists, on course-db's totals), and `subjects/*`.

### Materialized views

Each page view that needs a fast lookup has its own denormalized read model in course-db's release: a table holding only what that view shows, shaped as it shows it, keyed by the view's lookup, so one indexed read serves it well within the page budget. SQLite has no native materialized views, so each is a table that course-db's build fills from the canonical tables (`grades`, `course_offerings`, `teachings`, `instructors`) by SQL, in the same transaction and file that writes them; their names start with `mv_`. They can't fall out of sync, by construction:

- **Same build, same file.** No separate job, no incremental update, no path that writes canonical data without them. A release is immutable: a new file each time, opened `immutable=1`.
- **Derived from the canonical tables only, by SQL in the build**, never from the raw source data in a second code path.
- **Checked at build time.** The build fails if any view disagrees with the canonical tables, over every course. Each view is compared both ways with a recomputation, so a missing row fails like a wrong one, and checked against what course-db's totals compute on their own (`course_grades` and `instructor_grades`) and against bounds between a course's terms and its instructors.
- **Checked when a release opens.** The server refuses a release without the `mv_*` tables and columns it reads, or whose `mv_schema.version` is older than `MV_SCHEMA_VERSION` in `data/db.rs`, the same way it requires every other table.

The course page's views, keyed by the selections it can show: `mv_course` (course), `mv_course_terms` (course and term: every term offered, all 0 without grades), `mv_course_instructors` (course and instructor, with the name and first and last terms) and `mv_course_instructor_terms` (course, instructor and term). Each holds the grade report's full distribution (`{grade}_count`) and `grade_reports`; the course page reads the A to F counts. The test fixture's views are recomputed from its slice with course-db's SQL (`tests/fixtures/make-course-db.py`).

### Search

`courses:search`, `subjects:search` and `instructors:search` take a `query` and return results best match first, 20 a page by default and at most 100, from course-db's FTS5 tables. The query rules are course-db's, ported to Rust, except that courses matching every word rank above those matching some, and among courses that match every word the last word matches as a prefix whatever its length, since it may be half typed ("comp sc", "comp sci 57"), though not as a lone letter, which would match most courses; among those that match some words it follows the usual rules, so a half-typed word narrows the others' matches without adding thousands of its own: word starts match, whole words rank higher, numbers split from words, popular results rank higher, and queries with fewer than 5 results retry with one-typo corrections. A query is at most 200 bytes and 10 different words, and a repeated word counts once, since FTS5's cost grows faster than a query's terms. Typos are found with an index of each word with each letter deleted, built once per release, rather than by comparing a word with every word in the table. The server's search tests are course-db's search tests, ported case by case, plus the cases for courses that match every word and for a half-typed last word. `courses:search` also takes `ListCourses`' `filter`, an `order_by` of `number` or `number desc`, and returns a `total_size`, as v1's course search did; the filter and order are in the same SQL as the FTS5 match, so a filter narrows every match rather than a page of them, and whether to retry with typo corrections depends on how many courses match the filter.

### Legacy IDs

Every Get accepts a legacy ID in place of a current one and returns the current resource, whose `name` has the current ID. A resource lists its legacy IDs in `legacy_ids`, so madgrades.com can redirect old links.

## Accounts and tokens

Every call to the API's services needs an API token, sent as `authorization: Bearer <token>` metadata, which gRPC-Web sends as a header. `VersionService` and reflection are open. A token identifies who uses the API, and lets one be revoked without affecting anyone else.

People sign in with GitHub to manage their tokens. The server keeps an account's GitHub user ID, login, name and primary verified email, updated at each sign-in, and for each token a SHA-256 hash, never the token itself, so a token is shown once, when it's made. A token is `mg_` and 256 random bits, so it's recognizable in a leak and can't be guessed.

An account has up to 3 tokens, so each app can have its own and be replaced or cut off alone. Each has an ID (a UUIDv7, like an account's), a name its owner gives it, 1 to 60 characters once trimmed, its last 4 characters as a hint to tell it apart, where its value was made (`v1` for one imported from v1, `v2` otherwise), when its value was made and when it was last used. A token's hint is missing only where the server never saw its value: tokens carried over from `tokens`, which kept just the hash. Regenerating a token gives it a new value, shown once, and keeps its ID and name; the old value stops working at once. Deleting one stops it working. A site account has exactly one token, named "Site key", which `site-key create` replaces.

When a token was last used is kept in memory by the token check, which notes each call's token in a map without any I/O, and written to `api_tokens` once a minute in one transaction, and when the server stops. So the database gets at most one write per token per minute, none on a request's path, and a crash loses at most the last minute's uses, which only shows an older "last used".

Sign-in is GitHub's OAuth authorization code flow with PKCE. The sign-in in progress, its `state`, PKCE verifier and start time, is kept in an encrypted cookie, and the server refuses it 10 minutes after it started, so a copied cookie can't be replayed against the callback later. Who's signed in is kept in a signed cookie, which also holds a random CSRF token that every form (making, regenerating and deleting tokens, and signing out) must send back, and when the session started; the server ends a session after 7 days. Both cookies are `HttpOnly`, `Secure`, `SameSite=Lax` and for the whole host, and over https their names have the `__Host-` prefix (`__Host-mg_session`, `__Host-mg_sign_in`), so another subdomain can't set or shadow them. Over plain http, in local development, they're `mg_session` and `mg_sign_in`.

The token check is a layer over the server's whole router. Everything under `/madgrades.v2.*` needs a token except the paths it lists as public, `VersionService`'s and gRPC reflection's, so a new service needs one without doing anything. It rejects a call with the gRPC status `UNAUTHENTICATED`.

### The site key

madgrades.com calls the API from the browser, so whatever key it sends is public, and no check can prove a call came from the site: a script can copy the key and the `Origin` header. Instead, the site's key is worth no more than a visitor's own access:

- The site key is a token like any other, marked as the site's and allowed only from `https://madgrades.com`. The server rejects it with `PERMISSION_DENIED` when a call's `Origin` is anything else, or missing, so other websites can't use it from their visitors' browsers.
- It's rate-limited per IP address, at a level that's plenty for one person browsing the site. Someone who copies it into a script gets one visitor's worth of calls.

### Rate limits

Every request counts against a limit, and one over it is rejected with a `retry-after` saying when to try again: a gRPC call with `RESOURCE_EXHAUSTED`, anything else with `429 Too Many Requests`.

- The site key is limited per IP address, and counts pages rather than calls (below).
- A personal account is limited per account, from any address, with much more room than the site key; its tokens share the limit, so making more tokens doesn't make more room. That's what a personal token is for: anyone who wants real volume signs in and gets one, so the API knows who its heavy users are, and one abused token is revoked without affecting anyone else.
- Everything without a token, `VersionService`, reflection, the pages, the docs and `/v1`, is limited per IP address, to a bucket of 100 that refills at 10 a second: far more than a person browsing, and only there so one address can't flood the server. Signing in has its own bucket of 10 that refills at 1 a second, since each callback makes the server call GitHub.

Limits are token buckets kept in memory, which is enough for one server. An account's limit is stored with it, so one can be raised without a release. A bucket that has refilled is the same as a new one, so it's dropped, and memory holds only the callers of the last minute or so. The counts of each caller's calls for the logs are kept for 10,000 callers between summaries; calls from any more are counted together.

A client's address is its connection's, or, when the server is configured to trust the reverse proxy in front of it, the last address in `X-Forwarded-For`, which the proxy appends; the ones before it are whatever the client sent. An IPv6 client is limited by its `/56`, since an ISP usually gives one subscriber a whole `/56`.

The site key counts pages, since a page on madgrades.com makes anywhere from 1 to about 12 calls, depending on the page and on what the site has cached, and the limit should mean the same whatever a page's calls are. The site renders pages on its server and sends a new UUID in the `madgrades-page` header on every call it makes for one page. A page is charged as 16 calls on its first call, which covers its first 16 calls within 10 seconds; a 17th call, or a call after that, is charged as another page. A call without the header is a page of its own. So a script that copies the key pays a page per call, or reuses an ID and pays a call per call, the same as before pages were counted; and a person pays a page per page, however many calls it makes. The open pages are kept in memory for their 10 seconds, at most 100,000 at once; past that, every call is its own page.

The site key's limit is stored in calls, and sized in pages: its bucket holds 960 calls, 60 pages, and refills at 16 calls a second, a page a second. Someone clicking through a page a second, or opening 10 pages at once from a search and then a page a second, never empties it, while a script going faster is stopped within a minute or two, and copying the whole dataset through it takes hours. A page a second is 3,600 pages an hour per address, room for a dorm or campus network of people browsing behind one address. The server logs each address's call rate, so the limit can be set from real traffic. A site key's limit is changed with `site-key set-limit`, and takes effect on its next call ([CONTRIBUTING.md](../CONTRIBUTING.md#the-site-key)).

When madgrades.com is rate-limited, it answers the page with `429 Too Many Requests` and the API's `retry-after` as its `Retry-After`, and a page that says to slow down and try again shortly, rather than failing the page.

### Accounts from v1

v1's accounts are imported into `api.sqlite`, so nobody has to sign up again. v1 also signs in with GitHub, so each account keeps its GitHub user ID and is the same account when its owner signs in to v2. Its v1 token is imported as a hash, like any other token, named "Imported from v1", so existing keys work on v2, as well as on `/v1`, unchanged. The `import-v1` command reads an export of v1's `users` and `identities` tables and can run again without creating duplicates, so the last import can happen right before v1 is turned off. A rerun updates an account's v1 token to v1's current one, or deletes it if v1 has none now, and never touches a token made on v2 or the name and email of someone who has signed in to v2. It gives an account a v1 token only if the account has no tokens: one whose owner regenerated or deleted their v1 token and has others doesn't get the old value back.

### Pages

The site's pages, the docs included, are rendered on the server from templates that all extend one layout, `templates/base.html`, so they share one header, footer and stylesheet by construction. The header links to the docs and, when someone's signed in, has a menu under their GitHub avatar and login with their profile, their tokens and signing out (a `<details>` element, so it needs no script); otherwise it links to sign in with GitHub. Both account pages show the same profile header above their tabs. The only script is `/account/copy.js`, the Copy button next to a new token, served by the server so the CSP allows no inline script.

- `/`: what the API is, a quickstart and links.
- `/account`: the signed-in account's GitHub avatar, login (linking to their GitHub profile), name and email, when it was made, its rate limit in words, and Sign out. The profile comes from GitHub and refreshes at each sign-in.
- `/account/tokens`: the account's tokens, each with its name, hint, when it was made and last used, and Regenerate and Delete, each behind a confirm step that says the current value stops working; and a form to make one, with a required name, while the account has fewer than 10.
- `/auth/github`, `/auth/github/callback` and `/auth/sign-out`: signing in, which ends on `/account`, and out.

The account's pages send someone who isn't signed in to sign in. Every form is a POST with the session's CSRF token, and one without it, or from a session that has ended, does nothing. A token that isn't the account's, or a malformed ID, is `404`, the same as one that doesn't exist, so an account can't learn about another's tokens. A new or regenerated token's value is shown once, at the top of the tokens page in the form's response, and never put in a URL or cookie. Pages are `Cache-Control: no-store`, and their Content-Security-Policy allows inline styles, forms to the server itself and images only from `avatars.githubusercontent.com`.

## Docs

The API's docs are generated from the `.proto` files, so they can't disagree with the API:

- `buf build` writes the protos and their imports as a descriptor set with their source info, which keeps every comment. It's committed, and CI checks it matches the protos. The server embeds it in its binary and generates its Rust types from it.
- The docs pages walk the descriptor set with [prost-reflect](https://github.com/andrewhickman/prost-reflect): an index at `/docs` of the services and resources, and a page per resource at `/docs/{resource}`, by its singular name such as `/docs/courseOffering`, with its fields, and for each method its full gRPC name, its request fields and its response, each with its comment and a `buf curl` command that calls it. Fields are shown by their names in the `.proto` files. Field behaviors such as `OUTPUT_ONLY` and `IDENTIFIER` are shown next to the fields they mark. `/docs/migrate-from-v1` is a hand-written guide to moving from v1, in its own template: v1 is deprecated, and the guide, the docs index, the landing page and the tokens page share one notice that says so and gives the shutdown date.
- Comments are Markdown, as AIP-192 asks, rendered with [pulldown-cmark](https://github.com/pulldown-cmark/pulldown-cmark). Each method's comment has an example: the request and the response in protobuf text format, in `textproto` code blocks, which appear on its page as written.

`api-linter` requires every message, field and method to have a comment, so nothing reaches the docs undocumented.

## Configuration

The server's configuration is a textproto file, a `madgrades.config.v1.Config` message from `v2/proto/madgrades/config/v1/config.proto`, which the `MADGRADES_CONFIG` environment variable names. The server parses it once, when it starts, into one typed configuration: a field the message doesn't have, or a value that isn't valid, stops it with an error that names the field and what it should be. Optional sections are messages, present or absent, such as `backups` with its directory and how many to keep, and the course data's updates are a oneof of an interval or none. Every field has a default for local development, so the server runs with no file at all.

Secrets aren't in the file, so it can be committed and reviewed like code: the GitHub OAuth app's client secret, the cookie key and the GitHub token come from environment variables. Over `https`, the server is in production and refuses to start without sign-in and the cookie key. It also refuses to start while one of the variables the file replaced is set, naming the field that replaced it, rather than run on the defaults.

The configuration's package isn't part of the API: `build.rs` leaves it out of the descriptor set that reflection serves and the docs read.

## Routing

The server owns api.madgrades.com's port, and takes HTTP/1.1 and HTTP/2 on it, including HTTP/2 without TLS as gRPC clients send it locally. It serves the services under their package path, `/madgrades.v2.*`, taking gRPC, gRPC-Web and Connect, and reflection under `/grpc.reflection.*`, taking gRPC and gRPC-Web, the docs at `/docs`, the pages at the root and `/auth`, and forwards `/v1` unchanged to the Rails app, so both versions run behind one address with no separate proxy. Turning `/v1` off removes the forwarding rule.

Only `/v1` and `/assets/`, which v1's pages load, are forwarded. Rails serves its own sign-in and token routes outside them, so a path that leaves them once its dot segments are resolved, such as `/v1/%2e%2e/signout`, or that has an encoded slash or backslash, is a 404 rather than forwarded. The forwarded request's `X-Forwarded-For` is just the client's address, the one the rate limits use, so Rails sees the client rather than the proxy in front.

v1 is deprecated and is turned off on June 1, 2027. Every `/v1` response, including the server's own errors such as a 404, 413, 429 or 502, says so with `Deprecation: @1796688000` ([RFC 9745](https://www.rfc-editor.org/rfc/rfc9745), the time it was deprecated), `Sunset: Tue, 01 Jun 2027 00:00:00 GMT` ([RFC 8594](https://www.rfc-editor.org/rfc/rfc8594)), and a `Link` to the migration guide with `rel="deprecation"` and another with `rel="sunset"`. Both dates are constants in `src/v1.rs`, from which the headers and the docs' notice are written. `/assets/` and v2's responses don't get them.

Over https, the server answers only for `base_uri`'s host, from the request's URI or its `Host` header, and refuses any other with `421 Misdirected Request` and no body: the firewall lets in any Cloudflare address, and any Cloudflare customer can send requests from those naming any host. Locally, over http, it answers for any host.

## Code

Rust, in `v2/`:

- [tonic](https://github.com/hyperium/tonic) for gRPC, with `tonic-web` for gRPC-Web, `tonic-reflection`, and Connect translated to gRPC in an axum middleware with [prost-reflect](https://github.com/andrewhickman/prost-reflect)'s JSON mapping, mounted in an [axum](https://github.com/tokio-rs/axum) router that also serves the pages, and [askama](https://github.com/askama-rs/askama) for the pages, checked at compile time.
- [sqlx](https://github.com/launchbadge/sqlx) with its bundled SQLite, which has FTS5, and its math functions compiled in for search's ranking: a small pool of read-only connections for each `course-db.sqlite` release, which read the file through `mmap` so they share the OS's page cache, and one read-write connection for `api.sqlite`, whose queries are small. Static queries are checked against both schemas when they're compiled, with the offline cache in `.sqlx/`; a List's filters and order, and search, build their SQL from fixed strings with the request's values as bound parameters.
- [prost](https://github.com/tokio-rs/prost) generates the API's messages from the `.proto` files, and tonic's build step their services.
- [oauth2](https://github.com/ramosbugs/oauth2-rs) for GitHub sign-in, with [reqwest](https://github.com/seanmonstar/reqwest) on rustls to call GitHub, and axum-extra's signed and encrypted cookies.
- [governor](https://github.com/boinkor-net/governor) for the rate limits' token buckets, [clap](https://github.com/clap-rs/clap) for the binary's commands, and [csv](https://github.com/BurntSushi/rust-csv) to read v1's exports.

`cargo fmt`, `cargo clippy` with warnings as errors, and a 90% line coverage floor with `cargo llvm-cov`, as course-db has with Kotlin. Tests run against a small slice of a course-db release, `tests/fixtures/course-db.sql`, which `tests/fixtures/make-course-db.py` cuts from a release's `course-db.sqlite`. The server builds into a small Docker image from `v2/`, with a dev container in `.devcontainer/v2/`.
