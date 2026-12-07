-- Accounts, one per GitHub user, each with at most one API token.
CREATE TABLE accounts (
    id INTEGER PRIMARY KEY,
    github_id INTEGER NOT NULL UNIQUE,
    github_login TEXT NOT NULL,
    name TEXT,
    -- The GitHub account's primary email, if it's verified.
    email TEXT,
    -- The SHA-256 hash of the account's token. The token itself is never
    -- stored.
    token_hash BLOB UNIQUE CHECK (length(token_hash) = 32),
    token_created_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;
