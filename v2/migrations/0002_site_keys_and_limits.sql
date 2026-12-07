-- Site keys, rate limits, and accounts imported from v1.
--
-- An account is either a person's, signed in with GitHub, or a site's, whose
-- token works only from its allowed origin. SQLite can't add constraints to
-- a table, so this rebuilds `accounts` with the new columns.
CREATE TABLE accounts_new (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL DEFAULT 'personal' CHECK (kind IN ('personal', 'site')),
    -- A personal account's GitHub user.
    github_id INTEGER UNIQUE,
    -- The GitHub login, as of the last sign-in. Accounts imported from v1
    -- have none until their owner signs in.
    github_login TEXT,
    name TEXT,
    -- The GitHub account's primary email, if it's verified.
    email TEXT,
    -- The `Origin` a site account's token is allowed from, such as
    -- `https://madgrades.com`.
    allowed_origin TEXT UNIQUE,
    -- The SHA-256 hash of the account's token. The token itself is never
    -- stored.
    token_hash BLOB UNIQUE CHECK (length(token_hash) = 32),
    -- Where the token was made: `v2`, or `v1` for a token imported from v1,
    -- which an import may replace.
    token_source TEXT CHECK (token_source IN ('v1', 'v2')),
    token_created_at TEXT,
    -- The account's rate limit: a bucket of `rate_burst` calls that refills
    -- at `rate_per_second`. A site account's is per client address.
    rate_burst INTEGER NOT NULL DEFAULT 1000 CHECK (rate_burst > 0),
    rate_per_second INTEGER NOT NULL DEFAULT 20 CHECK (rate_per_second > 0),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    CHECK ((kind = 'personal') = (github_id IS NOT NULL)),
    CHECK ((kind = 'site') = (allowed_origin IS NOT NULL)),
    CHECK ((token_hash IS NULL) = (token_source IS NULL))
) STRICT;

INSERT INTO accounts_new (
    id, github_id, github_login, name, email, token_hash, token_source,
    token_created_at, created_at, updated_at
)
SELECT
    id, github_id, github_login, name, email, token_hash,
    CASE WHEN token_hash IS NOT NULL THEN 'v2' END,
    token_created_at, created_at, updated_at
FROM accounts;

DROP TABLE accounts;
ALTER TABLE accounts_new RENAME TO accounts;
