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

- **Each deployment pins its course-db release** (2026-12-13). v2 used to
  swap in whatever course-db marked latest, so every release reached the
  beta and production at once with structural checks only.
  `MADGRADES_COURSE_DB_RELEASE` names the release instead, set per
  environment in Madgrades/dockerfiles next to the image pins, so data goes
  to the beta first and rolling back is reverting a pin. It is an
  environment variable rather than a field of the textproto file, because
  the file is per kind of deployment (`public`, `internal`) and the pin is
  per environment. A pinned server serves that release or nothing: falling
  back to another release on disk could serve the very release a rollback
  pinned away from, and the rolling deploy keeps the old container serving
  until the new one is healthy.

- **Configuration from environment variables, for now** (2026-12-07). The
  owner's rule is textproto for configuration; v2 reads a handful of
  variables today; moving to a textproto file is #126.

- **The descriptor set is built by `build.rs`, not committed** (2026-12-12).
  A committed `descriptor.binpb` is a binary git can't merge, so every two
  pull requests that changed a `.proto` conflicted, and the merge queue
  dropped the later one for `merge_conflict` until its author merged main
  and rebuilt it. GitHub's merge queue runs no custom merge drivers, so a
  `.gitattributes` driver would fix local merges only. `build.rs` runs
  `buf build` instead, with buf pinned to 1.76.0 because the set's bytes
  differ between versions; the Dockerfile installs that release checked
  against its `sha256.txt`, and CI's Rust jobs install it with
  buf-action. Sources:
  [gitattributes merge drivers](https://git-scm.com/docs/gitattributes#_defining_a_custom_merge_driver),
  [buf build](https://buf.build/docs/reference/cli/buf/build/). #294.

- **Queries checked against one dev database with both schemas**
  (2026-12-07). sqlx's macros check a query against one `DATABASE_URL`, and
  the server reads two databases, so `cargo xtask dev-db` makes one with
  `api.sqlite`'s migrations and the course-db fixture's tables, whose names
  don't collide. CI checks the committed `.sqlx/` cache against it. Source:
  [sqlx's query macros](https://docs.rs/sqlx/0.9.1/sqlx/macro.query.html).
  #123.
- **`VACUUM INTO` for backups, and SQLite's math functions compiled in**
  (2026-12-07). sqlx has no online backup API; `VACUUM INTO` writes a
  consistent copy from a live connection. Search ranks with `ln`, which the
  bundled SQLite has only with `SQLITE_ENABLE_MATH_FUNCTIONS`, set through
  `LIBSQLITE3_FLAGS` in `v2/.cargo/config.toml`. Sources:
  [VACUUM INTO](https://sqlite.org/lang_vacuum.html#vacuuminto),
  [math functions](https://sqlite.org/lang_mathfunc.html). #123.
- **Account kinds as their own tables** (2026-12-07). `accounts` holds what
  every account has, and `personal_accounts` and `site_accounts` each refer
  to it by `(id, kind)`, so a column that applies to one kind can't sit empty
  on the other; tokens are their own table. #124.

- **The server starts before it has course data** (2026-12-07). On a fresh
  start it takes calls while it downloads the first course-db release, and
  the data's methods return `UNAVAILABLE` until the release opens, retrying
  the download every minute, rather than refusing to start when GitHub is
  down. The data's version is the release tag in use, so
  `MADGRADES_DATA_VERSION` is gone. Source:
  [AIP-193](https://google.aip.dev/193). #130.

- **Configuration from a textproto file, secrets from the environment**
  (2026-12-07). Replaces "Configuration from environment variables, for
  now". v2 reads a `madgrades.config.v1.Config` message as textproto from the
  file `MADGRADES_CONFIG` names, as the owner's rule asks, and parses it once,
  at startup, into the typed `Config`; unknown fields are errors. The file is
  found through an environment variable rather than a `--config` flag
  because every command reads the configuration and `docker compose exec`
  passes the container's environment but not its entrypoint's arguments, so
  `site-key create` and `import-v1` find the same file as the server. The
  GitHub client secret, the cookie key and the GitHub token stay in
  environment variables, so the file has no secrets and can be committed.
  The message is in its own package, left out of the API's reflection and
  docs, and parsed with prost-reflect's `text-format` feature, since
  prost-reflect was already a dependency. Sources:
  [text format spec](https://protobuf.dev/reference/protobuf/textformat-spec/),
  [prost-reflect](https://docs.rs/prost-reflect/0.16.5/prost_reflect/struct.DynamicMessage.html#method.parse_text_format).
  #126.

- **Account IDs are UUIDv7 in a 16-byte `BLOB`; times are Unix
  milliseconds in an `INTEGER`** (2026-12-07). `api.sqlite`'s account IDs
  are UUIDv7s made by the server with `Uuid::now_v7()`, stored as their 16
  bytes with `CHECK (length(id) = 16)` on `accounts.id` and every column that
  refers to it. A rowid would reveal how many accounts exist and invite
  guessing once shown anywhere, and would overlap v1's integer user IDs
  during the import; v7 is time-ordered, so inserts stay at the end of the
  index, and 16 bytes is less than half the 36-character text form. Times
  (`created_at`, `updated_at`) are `INTEGER` Unix milliseconds with
  `CHECK (... >= 0)`, since SQLite has no date type and a check on a text
  time can test only its shape, not that it's a real date; an integer
  compares and sorts as a number. In Rust, `AccountId` wraps `uuid::Uuid` and `time::Timestamp`
  wraps `jiff::Timestamp`, converted to and from the columns only in the
  persistence code. Sources:
  [RFC 9562, UUIDv7](https://www.rfc-editor.org/rfc/rfc9562#section-5.7),
  [SQLite datatypes](https://sqlite.org/datatype3.html),
  [STRICT tables](https://sqlite.org/stricttables.html),
  [jiff](https://docs.rs/jiff/1.0.3/jiff/struct.Timestamp.html). #142, #143.

- **Bounded request cost on the course data** (2026-12-08). A search query
  is at most 200 bytes and 10 distinct words; a filter at most 5
  restrictions, each field once; a request message at most 64 KB; a data
  method at most 10 s; and each course-db statement at most 2 s, enforced by
  a SQLite progress handler set when a connection is acquired (sqlx's
  `LockedSqliteHandle::set_progress_handler`), since dropping a request
  doesn't stop SQLite. A stopped statement is `DEADLINE_EXCEEDED`, not
  `RESOURCE_EXHAUSTED`, which madgrades.com reads as a rate limit to retry.
  Typo correction uses a SymSpell-style deletion index of hashes, built once
  per release (3 MB and 11 ms for the largest vocabulary, about 50 times
  faster per word than comparing every word). Page tokens are base64url of
  the offset and 8 bytes of a SHA-256 of the request's other fields
  (AIP-158), with the offset capped at 1,000,000: the cost of any offset is
  bounded by its table, so the cap only rules out absurd values, and a
  10,000 cap would stop paging through the 250,000 offerings. Downloads are
  capped at 512 MB gzipped and 4 GB gunzipped (a release is 113 MB and
  412 MB) and checked with `PRAGMA quick_check`. Sources:
  [SQLite progress handler](https://sqlite.org/c3ref/progress_handler.html),
  [trusted_schema](https://sqlite.org/pragma.html#pragma_trusted_schema),
  [SymSpell](https://github.com/wolfgarbe/SymSpell),
  [AIP-158](https://aip.dev/158). #157.

- **Security fixes before the first deploy** (2026-12-08). `/v1`
  forwarding accepts only paths still under `/v1` or `/assets/` after `Url`
  resolves their dot segments, and none with an encoded slash or backslash,
  so it can't reach Rails's other routes. The sign-in cookie carries its
  start time and expires on the server after 10 minutes, like the session.
  Over https both cookies use the `__Host-` prefix, which browsers enforce
  as `Secure`, `Path=/` and no `Domain`; plain http keeps the unprefixed
  names, since browsers may refuse a `__Host-` cookie there. Requests
  without a token get a per-address bucket of 100 refilling at 10 a second
  through the same governor limiter, and the sign-in routes one of 10 at 1 a
  second; IPv6 clients are bucketed by `/56`, the prefix ISPs commonly
  delegate to one subscriber, and the per-caller counts for the logs are
  capped at 10,000 callers per summary. `/v1` gets `X-Forwarded-For` set to
  the address the limiter uses. Over https a request for another host is
  refused with 421. Sources:
  [WHATWG URL, single-dot and double-dot segments](https://url.spec.whatwg.org/#single-dot-path-segment),
  [RFC 6265bis, cookie name prefixes](https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis#name-cookie-name-prefixes),
  [RFC 6177, IPv6 assignment to end sites](https://www.rfc-editor.org/rfc/rfc6177),
  [RFC 9110, 421 Misdirected Request](https://www.rfc-editor.org/rfc/rfc9110#name-421-misdirected-request).
  #155.

- **Named tokens in `api_tokens`, last use written once a minute**
  (2026-12-08). Tokens move from `tokens` (one per account, keyed by the
  account) to `api_tokens`, keyed by a UUIDv7 with the account as a foreign
  key, by expand and contract: migration 0002 copies every row (named
  "Imported from v1", "Default" or "Site key", with no hint, since only the
  hash was kept) and the server stops reading and writing `tokens`, which a
  later migration drops once the deploy is done. The token cap (3, lowered from 10 on 2026-12-08) is checked
  in the insert's own `WHERE`, so two requests can't both pass it, with a
  trigger as a backstop. A token's last 4 characters are stored as a hint,
  as GitHub and Stripe show them; 4 of 43 random base64 characters leave
  about 232 bits unknown. Last use is kept in an in-memory map by the token
  check and written by a task every minute, rather than an `UPDATE` per
  call or a spawned conditional `UPDATE`: no write or spawn on the request
  path, one transaction a minute for all tokens, and losing a minute of
  uses in a crash costs only an older date. A personal account's rate limit
  stays per account, shared by its tokens, so more tokens don't mean more
  calls. Regenerating keeps a token's ID and name and resets when its value
  was made and last used. Another account's token is `404`, the same as a
  missing one, as [GitHub does for private resources](https://docs.github.com/en/rest/using-the-rest-api/troubleshooting-the-rest-api#404-not-found-for-an-existing-resource).
  Sources: [SQLite UPDATE](https://sqlite.org/lang_update.html) (all
  right-hand sides see the old row), [SQLite triggers](https://sqlite.org/lang_createtrigger.html),
  [RFC 9562, UUIDv7](https://www.rfc-editor.org/rfc/rfc9562#name-uuid-version-7). #165.

- **The site key counts pages, not calls** (2026-12-08). A site page made 4
  to 12 calls, so a limit in calls meant a different number of pages for
  each page and cache state, and normal browsing on staging hit it. The site
  now sends one `madgrades-page` ID per page it renders, and a page is
  charged as 16 calls covering up to 16 of its calls; a call without an ID
  is a page of its own. Charging a fixed 16 rather than counting each page as
  1 keeps a reused ID from buying more calls than counting calls did, and
  works the same when the course page becomes one call. The site key's
  default is 60 pages that refill at a page a second (960 calls, 16 a
  second); `site-key set-limit` changes a key's limit. Sources:
  [governor's GCRA](https://docs.rs/governor/0.10.4/governor/_guide/index.html). #192.

- **The Connect protocol, translated to gRPC in one middleware**
  (2026-12-08). Plain HTTP clients call the API with JSON, as v1's did, and
  `buf curl --protocol grpc` failed through Cloudflare, which blocks native
  gRPC. The server serves Connect's unary calls, `POST` with JSON or
  protobuf and `GET` for every method, since every method only reads, by
  turning each into a gRPC call to the same path inside the router, so the token check,
  rate limits, cache and services are the ones gRPC uses, then turning the
  response back. JSON uses prost-reflect's serde support on the descriptor
  set the server already embeds; the new crates are `serde-value` and
  `ordered-float`, through prost-reflect's `serde` feature. Measured locally
  on the 2026-12-08 release (median server round trip, cached): GetCourse
  0.39 ms in all three protocols; ListCourses of 100, 0.45 ms in protobuf
  and 0.60 ms in JSON (16 KB and 26 KB); GetCourseGrades for General
  Chemistry I, 0.51 ms and 1.14 ms (24 KB and 72 KB). Uncached, over the
  100 most graded courses, GetCourseGrades' median is 3.8 ms in gRPC-Web
  and 4.4 ms in JSON, ShowCoursePage's 1.7 ms and 2.2 ms, so JSON costs
  about a tenth of a real call and gRPC-Web and Connect's protobuf cost
  the same. Rejected:
  [connectrpc](https://crates.io/crates/connectrpc) 0.9, the official
  connect-rust, which brings its own protobuf runtime (buffa) and code
  generator, so every service would be implemented twice;
  [connectrpc-axum](https://crates.io/crates/connectrpc-axum) 0.2, which
  needs pbjson code generation and about ten new crates (pbjson,
  pbjson-types, serde_qs, tower-http 0.7 and its own core crate);
  [axum-connect](https://crates.io/crates/axum-connect) 0.5, its own
  handler model, last released 2025-06; pbjson in our build, more generated
  code for what the descriptor set already describes. Sources:
  [Connect protocol](https://connectrpc.com/docs/protocol/),
  [proto3 JSON mapping](https://protobuf.dev/programming-guides/json/),
  [prost-reflect's serde support](https://docs.rs/prost-reflect/0.16.5/prost_reflect/struct.DynamicMessage.html#impl-Serialize-for-DynamicMessage).
  The methods aren't marked `idempotency_level = NO_SIDE_EFFECTS`: buf
  breaking reports that as a breaking change, so generated Connect
  clients keep using `POST`, and `GET` is for URLs built by hand.
  #199, #198.
- **CORS from any origin for the services** (2026-12-08). Browsers on any
  site call `/madgrades.v2.*`, as v1 allowed, with
  `Access-Control-Allow-Origin: *` and no credentials: tokens travel in a
  header, not a cookie, and the site key's origin is checked by the token
  check, so allowing an origin exposes nothing. The pages and sign-in
  routes, which use cookies, get no CORS headers. A small middleware rather
  than tower-http's `CorsLayer`, which answers preflights for every path.
  #154.

- **Typos matched in every search, from an `fst` vocabulary** (2026-12-08).
  Every query word of 4 or more letters matches the indexed words one typo
  away (two for 6 or more letters), in tiers ranked after exact matches,
  and a word no indexed word matches is replaced by its closest match. The
  vocabulary is FTS5's `fts5vocab`, built into an in-memory `fst` map when
  a release opens and searched with its Levenshtein automaton, as
  Meilisearch and tantivy look up typos. Considered: the SymSpell deletion
  index the server had (only one typo, and only when a query found fewer
  than 5 results), FTS5's trigram tokenizer (a second, larger index in
  course-db's release, and trigram matches rank poorly for short words),
  and spellfix1 (a C extension sqlx would have to load). Typo suite: 66.6%
  of one-letter typos of the site's examples found their course first and
  83.9% in the top 3 before; 99.2% and 99.8% after. #212.

- **Search statements run in parallel and SQLite keeps no memory
  statistics** (2026-12-11). A course search's counts and pages, and a
  page's course details, run at once on the pool's connections. SQLite is
  built with `SQLITE_DEFAULT_MEMSTATUS=0` (`v2/.cargo/config.toml`): with
  statistics on, every allocation takes a global mutex, so two statements
  on different connections took 3 to 4 times as long as one alone. Typo
  automata come from `levenshtein_automata`'s parametric builder, made
  once, as tantivy does, instead of `fst`'s `Levenshtein`, which built a
  DFA per word (0.5 ms for "calculus"); it is built without
  transpositions, so it finds what `fst`'s did. Searches join matches to
  `course_grades` by rowid when a release numbers both tables alike,
  checked when it opens. ShowSearchPage on the 2026-12-11 release:
  calculus 4.05 to 1.9 ms, comp sci 300 13.35 to 8.1 ms, intro 6.66 to
  3.9 ms. Considered: ranking matches in memory from FTS5's rowids and
  scores (no faster: sqlx hands each of thousands of rows across a
  channel), and a per-connection temporary table of ranks (40% faster
  ranking, but a build per connection). Sources:
  [SQLite compile options](https://www.sqlite.org/compile.html#default_memstatus),
  [levenshtein_automata](https://docs.rs/levenshtein_automata). #255.

- **Explore and search pages get page methods** (2026-12-08). The explore
  table was already one List call on the totals (about 4 ms), but the page
  also read the whole subject list for codes and chip names, the term list
  for the coverage note and BatchGetInstructors for chips, and, with more
  than 8 subjects or picked instructors, several Lists merged by the site.
  `ShowExplorePage` and `ShowSearchPage` return all of it in one call, with
  filters of any size, so the site renders without processing data and
  drops its multi-call paths. The lists reuse the List methods'
  `ListRequest`, built by the server. #213.

- **An MCP server at `api.madgrades.com/mcp`, with rmcp** (2026-12-08).
  AI assistants (Claude, ChatGPT, Cursor) look up grades through MCP's
  Streamable HTTP transport, served by api-v2 itself at `/mcp` rather than
  a separate `mcp.madgrades.com`: same binary, host, certificate and
  deploys, and its tools call the services in-process, so they read the
  page methods' materialized views and the response cache. The official
  Rust SDK, [rmcp](https://crates.io/crates/rmcp) 3.12, mounts as a tower
  service in the axum router; it runs stateless (no sessions, as the
  2026-07-28 protocol drops them) with JSON responses, so any instance
  answers any request. Anonymous and read-only, limited per client network
  in its own bucket of 120 calls refilling at 1 a second, and answered over
  the limit with `429` and a JSON-RPC error for the request's ID. Tools
  take what people say ("COMP SCI 300", "Fall 2024", "renault") and resolve
  it through the search and page methods; a name that matches nothing is a
  tool error with the closest matches, which the assistant reads and acts
  on. Considered: implementing JSON-RPC by hand (the protocol's versions,
  negotiation and schema generation are what the SDK keeps current), and
  exposing the Connect API to assistants through OpenAPI (assistants'
  connectors speak MCP, and the resource methods need several calls per
  question). Sources: [MCP transports](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports),
  [rmcp](https://github.com/modelcontextprotocol/rust-sdk). #189.

- **The Docker image job runs madgrades.com's Playwright suite against the
  image it built** (2026-12-08). The site is the API's main client and its
  suite is hermetic (a committed course-db fixture, `no_updates`, the
  browser reaching only the site), so it runs on every PR here as well as
  on the site's. It uses the site's main branch built from source, the
  same code its image is built from, so no site image is pulled. The repo
  is public, so the hosted minutes are free.

- **The site key's limit is sized for a shared address, and checks get a
  bucket of their own** (2026-12-11). A person on the beta got "Slow down"
  after an automated check on the same home network drained the bucket
  they shared, 1 page a second per address. At launch the same budget
  would stop real students: UW-Madison's Wi-Fi gives devices private
  10.140.x.x and 10.141.x.x addresses that must be translated to public
  ones to leave campus, and phone carriers use carrier-grade NAT, where one
  IPv4 address can stand for hundreds or thousands of people. The
  default is now 600 pages that refill at 6 a second (9,600 calls, 96 a
  second), and a migration moves site keys still on the old default. The
  refill is nearly twice the whole site's peak-hour average (3.4 pages a
  second in the 2026 enrollment week), so even if all of it came through
  one address it fits, and the bucket absorbs a class opening one link at
  once. A scraper from one address is held to 6 pages a second, half of
  the 12 a second the beta served without errors in its load test (one at
  10 a second is stopped within three minutes), and the data is published
  openly anyway. Our own checks send a check key (`MADGRADES_CHECK_KEY`)
  in `madgrades-check`, which the site forwards; the site key's calls that
  carry it share one bucket of the site key's size from any address, so a
  check never spends a visitor's budget, and a wrong key is just a
  visitor's call. Considered: a signed per-visitor cookie with a per-network
  ceiling (the beta's HTML is cached at the CDN, which a `Set-Cookie` on
  first visits would stop, and a scraper that drops cookies gets a new
  visitor each time, so the ceiling does the work either way); Cloudflare
  rate limiting at the edge (the Free plan has one rule, counted by IP
  only over 10 seconds; counting by IP with NAT support and the bot score
  need Enterprise). Sources: [UWNet troubleshooting, KB 9727](https://kb.wisc.edu/9727),
  [Campus IP addressing, KB 3714](https://kb.wisc.edu/3714),
  [Cloudflare on CGNAT](https://blog.cloudflare.com/detecting-cgn-to-reduce-collateral-damage/),
  [Cloudflare rate limiting rules](https://developers.cloudflare.com/waf/rate-limiting-rules/). #269.

- **What a course leads to is computed in api-v2, in memory per release**
  (2026-12-11). The prerequisites page and the subject page's "Where to
  start" count the courses a course eventually leads to, following course-db's
  requisite links (`current_course_requisite_edge`) forward. The server
  reads the links into a graph the first time a release is asked and walks
  it once per course (about 100 ms once; about 3,300 courses and 6,800
  links in the 2026-27 Guide). Considered: a recursive SQL query per course
  (about 30 ms each, and a subject ranks dozens of courses per request);
  a course-db `mv_` table (it would need a course-db release for a number
  only these pages use). Counts include only courses offered in the last 5
  academic years, and ranking never uses grades. #277.
- **First courses are chosen by what the catalog lets a new student into,
  not by whether requisites name a course** (2026-12-24). `starting_courses`
  took "names no course" for "needs nothing", so of the 168 courses the site
  showed from it, 33 had no way in without a consent, a declared program or
  a junior or higher standing. It also put CHEM 103, which a math placement
  opens, with the follow-on courses, and an unread text counted as needing
  nothing. `first_courses` and `gated_first_courses` read the
  requisites' tree instead, print the catalog's own words on every course,
  and list all that qualify by course number, since a cut at 4 dropped
  courses before the site could filter.
  A course after others' courses must need only ones that need none
  themselves: without that, CIV ENGR 340 and E C E 230 passed for first
  courses, two or three courses deep. Sophomore standing doesn't count as
  open, even beside a course, since a first-year can't enroll, and a course
  that needs QR-A or Communication A is with the placement ones: a new
  student has met neither. #339. They are new
  fields rather than a new meaning for the old ones because the live site's
  tests, which run against every new server, expect the old lists; those
  still work, less courses whose requisites weren't fully read, and can go
  once no site reads them. The rule is in
  [v2/docs/design.md](../v2/docs/design.md#requisite-graph).
- **A subject's most-taken introductions are first courses too**
  (2026-12-25). The rule above first asked only that 3 courses build on
  one, but no requisite names many a usual introduction: the most-taken
  open course numbered 100 to 299 was missing in 81 subjects, HISTORY
  listed only CHICLA 245 as open without a course and ASTRON only 160. So
  the 3 with the most students graded in the last academic year count as
  well. Measured on the 2026-27 Guide and 2025-26 grades, in release
  `db-2026-12-24-7d9e9da`:
  - The 3 are picked among the courses a new student can get into. Picked
    among all courses under 300, those needing a course took places: E M A
    had no list and ECON 100, ENGL 177 and PHILOS 210 were missing.
  - Titles with "seminar", "workshop" or "topics" don't count (19 cards,
    such as Freshman Seminar in Genetics), nor do numbers under
    100 (University Band) or fewer than 10 students (3 cards, of 6 or 7).
    A rule by credits was worse: at 1 credit are CBE 150 and OCC THER 100,
    their subjects' introductions, and all of MIL SCI's.
  - Later semesters of a language, by the Guide's designation, and
    honors-only courses are left out on either ground: 54 cards of the
    first rule, such as Fifth Semester Chinese.
  - "First year students only" and "students required to take the MSN ESLAT
    cannot enroll until ..." now read as open to a new student, which adds
    ENGL 100, COM ARTS 100, LSC 100, INTEGSCI 100 and SOC WORK 100.
  The lists go from 286 cards in 92 subjects to 423 in 128. The most-taken
  open course is still missing in 9: a later semester (SPANISH 226,
  HEBR-MOD 202), honors only (BIOCORE 181), or titled topics, a workshop or
  a seminar (ASIAN AM 240, CLASSICS 102, DANCE 110, INTER-AG 175, LITTRANS
  276, PHARMACY 225).
- **A first course leads to courses of its own subject** (2026-12-25).
  ECON's list opened with The Real Estate Process (ECON 306), which 16 real
  estate courses follow and no economics course. At least one of the 3 or
  more courses a first course leads to must now be listed under the
  subject, directly or through others; the most-taken introductions still
  count without any. Measured in release `db-2026-12-24-76a703a`, where the
  rule before gave 419 cards in 128 subjects:
  - It drops 17 cards and empties no list. 15 are cross-listed, such as
    The Real Estate Process under ECON, A A E and URB R PL. The cost is a
    few fair ones: Introductory Ecology under BOTANY and ZOOLOGY,
    Introduction to the Earth System under ENVIR ST, and Understanding
    Political Numbers under POLI SCI.
  - Asking that one of the subject's courses name it directly drops the
    same 17 and General Botany under BIOLOGY. Asking for 2 or 3 of the
    subject's courses drops 22 or 27, and for 2 or 3 that name it 54 or
    70, which empties GREEK and REAL EST.
  - A second half is left out of the open group when its title is another's
    of the subject with `II` for `I`: A F AERO 102 and 202, for which the
    Guide prints no requisite. ESL 118 Academic Writing II stays, since a
    placement opens it, and so do MIL SCI 211 Leadership Lab 2B and
    ASIALANG 114, which no rule this simple covers.
  The lists hold 400 cards in 128 subjects. COMP SCI 252 stays: 11 COMP SCI
  courses follow it.
  - COMP SCI 300's requisites can be read two ways, so course-db keeps them
    as text. Under either, "placement into COMP SCI 300" opens it, so an
    unread text that names a placement into the course itself counts,
    unless "and" follows it (MUS PERF 102 to 104).
- **The subject page says when a listed language goes on**
  (2026-12-25). Later semesters are left out of the first courses, so
  SPANISH's list told a student with high school Spanish only of SPANISH
  101 and two courses on culture. `has_later_language_semesters` is true
  when the list has a first semester and the subject offered a later one in
  the last 3 academic years: 17 subjects. It doesn't ask for a printed
  placement, which only 5 of them have (ASIALANG, FRENCH, GERMAN, HEBR-MOD,
  SPANISH): the others print the semester before, and a student who knows
  the language is as badly served by the first there. So a reader of the
  field must not promise a placement test.

## Product

- **The site key and per-address limits** (owner, 2026-12-07). madgrades.com's
  key is public, allowed only from its origin and limited per client
  address, generously for campus networks; the site shows "Slow down" and
  retries. Details in [v2/docs/design.md](../v2/docs/design.md#the-site-key).
- **v1 accounts and tokens are imported** (owner, 2026-12-07), so existing
  keys keep working on v2.
- **A developer portal: profile and named tokens** (2026-12-08). Every
  page has a header with Docs and Account (with the GitHub avatar and
  login) or "Sign in with GitHub". `/` is the landing page only; `/account`
  shows the GitHub profile, member since, the rate limit in words and Sign
  out; `/account/tokens` lists up to 3 named tokens, each regenerated or
  deleted on its own behind a confirm step, with a new or regenerated value
  shown once in the form's response. v1 tokens were imported and work with
  `/v1` and v2, which the landing page says. Details in
  [v2/docs/design.md](../v2/docs/design.md#pages). #165.

- **Every page, docs included, extends one layout** (2026-12-08). The
  header, footer and stylesheet exist once, in `templates/base.html`, so the
  docs and the account pages look and behave the same by construction. The
  signed-in header is a menu under the avatar and login (Profile, Tokens,
  Sign out), as developer portals usually have, built on `<details>` so it
  needs no script. The only script is the Copy button's, a same-origin file,
  so the CSP adds `script-src 'self'` and still allows no inline script.
- **Course search ranks courses that match every word first** (2026-12-08).
  Searching ORs the query's words, so popular courses that match one word
  ("math") outranked the one that matches all of them ("math 222"). v2 now
  runs the query with AND, then fills the rest with the OR query's results,
  each ranked by BM25 and popularity as before. Two FTS5 queries cost about
  half a millisecond more than one on the 2026-12-07 release ("comp sci
  577" about 6.5 ms). course-db's `Search` still ORs; its ranking tests pass
  unchanged here. #172.
- **Course search ranks courses taught lately first** (2026-12-12). BM25
  over course_search tells courses that match a query the same way apart
  only by row length, and popularity counted all-time students on a log
  scale, so "comp sci" led with COMP SCI 132 Using Computers, last taught
  in Spring 2000, and "statistics" with STAT 224, last taught in 2017.
  Within each text tier (every word, every word with typos, some words,
  some with typos), courses now rank by:
  1. a title equal to the query, however old, as a subject and number
     already names its course;
  2. how well they match the words. In a tier that matches every word,
     that is a BM25 score at least half the tier's best, so a word found
     only in a long subject name (COUN PSY for "psych") follows the
     subject's own courses. In a tier that matches some words, it is
     matching more of them;
  3. taught in the last 3 academic years, the subject page's window;
  4. A to F students in those years;
  5. BM25 times all-time popularity, which orders the older courses.

  Grades never count. Ranking on students a year alone, without step 2,
  put weak matches such as ENGL 100 ("comp") among COMP SCI courses for
  "comp sci 300". Each connection totals every course's recent students
  into a temporary table when it opens (about 15 ms, 7,468 courses):
  summing each match's terms during the search doubled its cost. On the
  2026-12-12 release, the budget's searches take 4 to 56% longer (fastest
  of 27 runs: ShowSearchPage "comp sci 300" 7.95 to 10.40 ms, "psych" 2.88
  to 4.29 ms), within every budget. Exact-title-first moves
  "operations management" to O T M 750, last graded in 2005, and the site's
  examples whose top course changed are repinned. The close-match and
  words-matched terms embed the tier's FTS5 queries in the SQL rather than
  binding them, as `exact_title` already did: a query's words are only
  letters and numbers, quotes are doubled anyway, and `Plan` binds no values
  in its order. The best score is the tier's unfiltered, so a filtered
  search may have no close match on its page and rank by recency alone.
  course-db's `Search`
  still ranks by BM25; the parity tests compare what each finds. #305.
- **Course descriptions are a search tier of their own** (2026-12-12). A
  search for what a course teaches found nothing when its title words
  differ ("machine learning" missed COMP SCI 540 Introduction to
  Artificial Intelligence). course-db indexes each course's current Guide
  description in `course_description_search`, an FTS5 table numbered as
  `course_search`, about 4.6 MB on disk, mapped and shared like the rest
  of the release, so it costs no memory per connection. Building the same
  index in the server instead would take about 0.4 s and 4 MB per
  connection, or a shared in-memory database kept alive across the pool.
  A separate table, rather than a low-weighted column of `course_search`,
  keeps every description match below every course whose number, subjects
  and titles match all the words, even with typos, however long the
  description, and leaves `course_search` as older servers read it.
  - The tier precedes the tiers that match some words: for "neural
    networks", Matrix Methods in Machine Learning (its description has
    both words) is a better match than Introduction to Computer Networks
    (its title has one). Placed before the title typo tier instead, it
    cost 2 of the typo suite's 624 cases, as descriptions matched a
    misspelled title's other words.
  - It ranks by students a year, then all-time students, without BM25:
    every match has every word in a long text, and BM25 scored a row at a
    time took seconds for a page deep in a common word's matches.
  - A query with a number skips it, since descriptions use numbers to
    name requisites, so "comp sci 300" would rank courses that require
    COMP SCI 300.
  - A word only descriptions have, in 3 or more of them ("matlab",
    "crispr", "neurons"), is a word, not a typo to correct to a title
    word: such words join the course vocabulary without a count, so no
    typo is corrected to one, they have no typo matches of their own, and
    only counted words make a half-typed word a prefix, since a
    misspelling is often the start of a word one description has. A word
    in one or two descriptions is as often a misspelling ("behaviour",
    "intoductory", "convert") and is still corrected; with every
    description word, the typo suite lost "convert choir".
  - The server checks that the table's rowids are its courses' when a
    release opens, and searches without descriptions if not.

  On the 2026-12-12 release with the table added, the budget's searches
  take the same time as without it (fastest of 3 alternating runs, -25 to
  +36%, as calls the change can't affect vary), and a page deep in "the"'s
  description matches takes about 8 ms. #305.
- **A half-typed word ranks as the word it starts; a word beats a number**
  (2026-12-12). Two fixes to course search's ranking. #305.
  - "calc" missed MATH 221 and 222, Calculus and Analytic Geometry 1 and 2,
    from its top 5. The last word, as typed, is matched whole and as a
    prefix, so rows with the word itself rank first. "calc" is mostly
    Guide's abbreviation in short titles, in 13 rows, and BM25 scored those
    rows' whole-word match about 2.5 times MATH 221's "calculus", so they
    alone were close matches. A half-typed word is now matched only as a
    prefix when a longer word that starts with it is in more rows, as
    "calculus" is, unless it is a subject's first word, such as "comp",
    "stat" or "psych", which students type whole. Of 55 short searches, 15
    change top 5, each to the introductory courses students take: "bio"
    leads with BIOLOGY 152 Introductory Biology, not veterinary courses,
    and "span" with Spanish courses, not Nutrition in the Life Span.
  - "econ 101" ranked BIOLOGY 101 Animal Biology above ECON courses: among
    courses that match some words, those matching as many rank by students.
    Among those, one with a word that's not a number now ranks first.
    Weighting a number half a word instead lost "cop sci 300", whose number
    names the course.

- **Deep pages in one call with `skip`** (2026-12-08). Page tokens only go
  forward, so madgrades.com walked to page 1400 of the explore table with
  several max-size List calls, about 10 s uncached. List and Search requests
  take AIP-158's `skip`, added to the token's offset (at most 1,000,000, as
  before), so any page is one call. A page's query selects the page's IDs
  with the `LIMIT` and `OFFSET` and then reads those rows, since SQLite
  otherwise sorts every column of every row the offset passes over (14 ms
  to about 8 ms for ListCourses at offset 14,000 by `graded desc`). The
  rest needs course-db: a grade totals row for every resource and covering
  indexes per sort make the same page an index scan, under 1 ms. Sources:
  [AIP-158](https://aip.dev/158),
  [SQLite query planner](https://sqlite.org/optoverview.html). #183.
- **Page methods and materialized views** (2026-12-08). Each madgrades.com
  page gets one site-only page method returning its view model, read from
  course-db's `mv_*` tables, which the release build derives from the
  canonical tables and checks. The course page took up to seven calls with
  page chains and decoded every section in Node: Research 990's
  `GetCourseGrades` was 276 ms and 541 KB. `ShowCoursePage` answers it in
  about 8 ms with 41 KB, PSYCH 202 in about 4 ms with 16 KB. Rejected: a
  singleton `courses/{course}/page` with Get (AIP-131 forbids the selection
  fields on a Get), filters in the resource name (one name per selection,
  permanent), a read mask on `GetCourseGrades` (masks trim fields, they
  don't filter, and AIP-157 deprecates request masks), per-course JSON
  blobs (untyped, unchecked by the schema), and plain views with covering
  indexes (the per-instructor credit and per-term sums still read every
  grade row of a course per request). Details in
  [v2/docs/design.md](../v2/docs/design.md#page-methods).
- **v1 shuts down June 1, 2027** (owner, 2026-12-08). v1 is deprecated
  from 2026-12-08 and turned off on 2027-06-01, about 6 months' notice. The
  docs' shared notice (landing page, docs index, tokens page and migration
  guide) and the README give the date. Every `/v1` response, errors
  included, carries `Deprecation: @1796688000` (RFC 9745),
  `Sunset: Tue, 01 Jun 2027 00:00:00 GMT` (RFC 8594) and a `Link` to the
  migration guide with `rel="deprecation"` and `rel="sunset"`. v2 adds them
  where it forwards `/v1`, since all public v1 traffic reaches Rails through
  it (the Rails container publishes no port and Caddy sends
  api.madgrades.com only to api-v2), so the Rails app is unchanged. Both
  dates are one constant each in `v2/src/v1.rs`. Turning v1 off is a
  separate step. Sources: [RFC 9745](https://www.rfc-editor.org/rfc/rfc9745),
  [RFC 8594](https://www.rfc-editor.org/rfc/rfc8594). #197.
- **One SQL style, linted with sqlfluff** (owner, 2026-12-11). Layout
  follows Mozilla's SQL style guide (clause keywords at the left margin,
  contents indented under them, upper-case keywords and functions, explicit
  `AS` and join types, CTEs over subqueries); naming follows
  sqlstyle.guide. sqlstyle.guide's river alignment was rejected: no linter
  can check it and renaming one keyword re-indents the whole query. Static
  queries live in `.sql` files read with `query_file!`; sqlfluff 4.5.0
  (dialect `sqlite`) lints them in the v2 workflow's Rust job. The guide,
  with the deviations SQLite, FTS5 and sqlx need, is
  [v2/docs/sql-style.md](../v2/docs/sql-style.md). Sources:
  [Mozilla's SQL style guide](https://docs.telemetry.mozilla.org/concepts/sql_style),
  [sqlstyle.guide](https://www.sqlstyle.guide),
  [sqlfluff's rules](https://docs.sqlfluff.com/en/stable/reference/rules.html).
  #265.
- **Requisites and programs as course-db prints them** (2026-12-11).
  `CourseService.GetCourseRequisites` serves `courses/{course}/requisites`,
  a singleton like a course's grades, so `ListCourses` stays small. The
  parsed tree is a `google.protobuf.Struct` in the shape
  madgrades-extractor's `docs/output.md` documents, rather than a message
  per node type: there are 13 node types and the extractor adds more, and a
  client shows the text for any it doesn't know. Every listing the tree
  and exclusions name comes back once with its course, found by the
  subject's abbreviation and number as `ResolveCourseListing` finds one, in
  one statement. `ProgramService` keys programs by course-db's slug, such
  as `programs/computer-sciences-bs`; `ListPrograms` leaves out the
  requirements. Each source is the edition, the Guide's PDF, the archived
  copy at its commit, and the page and column. #272.
- **An older server can run on a newer `api.sqlite` that says so**
  (2026-12-24, #334). It used to refuse any migration it didn't know, so a
  release with a migration could only be undone by restoring a backup, which
  loses the accounts and tokens made since. sqlx's down migrations were
  rejected: they run only in an emergency and can drop data. Each migration
  now sets SQLite's `user_version`, in its own transaction, to the oldest
  server that can use the database after it. One that says nothing is
  refused, as before. Sources:
  [`user_version`](https://www.sqlite.org/pragma.html#pragma_user_version),
  [sqlx's `Migrator`](https://docs.rs/sqlx/latest/sqlx/migrate/struct.Migrator.html).
- **Students a year count back from the newest term with grades**
  (2026-12-24, #336). They were the A to F grades of the last 3 academic
  years back from the newest listed term, divided by 3. A term is listed
  months before its grades are reported, so it counted as an empty one and
  the number was 17% too low at the median. Search ranks by the new number,
  still among the courses offered in the 3 years up to the newest listed
  term. It is a new field, `graded_per_year`, because the site's
  screenshots show the old one and the site can only pin an API image
  built from main; the old field goes once the site reads the new one.
- **A designation's list holds every course the Guide counts for it**
  (2026-12-24). The 2026-27 Guide says a course with "or" in its Breadth
  designation "is eligible to count in one Breadth area, but not both"
  (undergraduate PDF, page 440) and that Natural Science & Wellness +
  Laboratory courses "also meet the definitions for the Natural Science &
  Wellness designation" (courses PDF, page 4). A list by exact label left
  out 220 of 839 Humanities courses and 447 of 820 Natural Science &
  Wellness ones. So the server puts an "or" label's courses in each part's
  list and + Lab's in the plain one's, and an "or" label's slug, which old
  links have, stands for its parts. Rejected: matching on the site, since
  the filter, its counts, paging and suggestions all come from one list on
  the server; and putting Literature under Humanities, or Biological and
  Physical Science under Natural Science, since the Guide has that as some
  degrees' rule and not the label's, and those degrees also need credits in
  each. A course's own printed labels don't change.
