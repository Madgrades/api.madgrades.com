-- Accounts and their API tokens.
--
-- An account is a person's, signed in with GitHub, or a site's, whose token
-- works only from its allowed origin. Each kind's columns are in its own
-- table, which can only refer to an account of that kind, so no column
-- applies to one kind and sits empty for the other.

-- Every account, with what all kinds have: a rate limit, a bucket of
-- `rate_burst` calls that refills at `rate_per_second`. A personal account's
-- is per token, and a site account's per client address. The limits are
-- `u32`s above 0 in the server.
--
-- IDs are UUIDv7s the server makes, as their 16 bytes: unlike a rowid they
-- don't say how many accounts there are or invite guessing, and being
-- time-ordered they keep inserts at the end of the index. Times are Unix
-- milliseconds, which sort and compare as numbers.
CREATE TABLE accounts (
    id BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    kind TEXT NOT NULL CHECK (kind IN ('personal', 'site')),
    rate_burst INTEGER NOT NULL CHECK (rate_burst BETWEEN 1 AND 4294967295),
    rate_per_second INTEGER NOT NULL CHECK (rate_per_second BETWEEN 1 AND 4294967295),
    created_at INTEGER NOT NULL CHECK (created_at >= 0),
    updated_at INTEGER NOT NULL CHECK (updated_at >= 0),
    -- What the kinds' tables refer to, so their kind must match.
    UNIQUE (id, kind)
) STRICT;

-- A person's account: one per GitHub user.
CREATE TABLE personal_accounts (
    account_id BLOB NOT NULL PRIMARY KEY CHECK (length(account_id) = 16),
    kind TEXT NOT NULL CHECK (kind = 'personal'),
    github_id INTEGER NOT NULL UNIQUE,
    -- The GitHub login, as of the last sign-in. An account imported from v1
    -- has none until its owner signs in.
    github_login TEXT CHECK (github_login != ''),
    name TEXT,
    -- The GitHub account's primary email, if it's verified.
    email TEXT,
    FOREIGN KEY (account_id, kind) REFERENCES accounts (id, kind) ON DELETE CASCADE
) STRICT;

-- A site's account, whose token works only from its origin.
CREATE TABLE site_accounts (
    account_id BLOB NOT NULL PRIMARY KEY CHECK (length(account_id) = 16),
    kind TEXT NOT NULL CHECK (kind = 'site'),
    -- The `Origin` the token is allowed from, such as `https://madgrades.com`.
    allowed_origin TEXT NOT NULL UNIQUE CHECK (
        allowed_origin GLOB 'http://?*' OR allowed_origin GLOB 'https://?*'
    ),
    FOREIGN KEY (account_id, kind) REFERENCES accounts (id, kind) ON DELETE CASCADE
) STRICT;

-- An account's API token, at most one each. Only its SHA-256 hash is
-- stored, never the token.
CREATE TABLE tokens (
    account_id BLOB NOT NULL PRIMARY KEY CHECK (length(account_id) = 16)
        REFERENCES accounts (id) ON DELETE CASCADE,
    hash BLOB NOT NULL UNIQUE CHECK (length(hash) = 32),
    -- Where it was made: `v2`, or `v1` for a token imported from v1, which an
    -- import may replace.
    source TEXT NOT NULL CHECK (source IN ('v1', 'v2')),
    created_at INTEGER NOT NULL CHECK (created_at >= 0)
) STRICT;
