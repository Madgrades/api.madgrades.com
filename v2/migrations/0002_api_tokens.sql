-- Named API tokens, several per account, replacing `tokens`, which allowed
-- one. Every `tokens` row is copied in here; `tokens` stays, unused, until
-- a later migration drops it.

-- An account's API tokens: at most 10 for a person's account, and exactly
-- one, named "Site key", for a site's. Only a token's SHA-256 hash is
-- stored, never the token.
CREATE TABLE api_tokens (
    -- A UUIDv7 the server makes, as its 16 bytes, like an account's ID.
    id BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    account_id BLOB NOT NULL CHECK (length(account_id) = 16)
        REFERENCES accounts (id) ON DELETE CASCADE,
    -- What its owner calls it, trimmed, such as "Course planner".
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 60 AND name = trim(name)),
    hash BLOB NOT NULL UNIQUE CHECK (length(hash) = 32),
    -- The token's last 4 characters, so its owner can tell which one it is.
    -- It's NULL only for a token whose value the server never saw: one
    -- copied from `tokens`, which kept just the hash.
    hint TEXT CHECK (length(hint) = 4),
    -- Where its value was made: `v2`, or `v1` for a token imported from v1,
    -- which a later import may update.
    source TEXT NOT NULL CHECK (source IN ('v1', 'v2')),
    created_at INTEGER NOT NULL CHECK (created_at >= 0),
    -- When it was last used, to the minute, or NULL if it hasn't been.
    last_used_at INTEGER CHECK (last_used_at >= created_at)
) STRICT;

-- An account's tokens, oldest first, for its page and the 10-token cap.
CREATE INDEX api_tokens_by_account ON api_tokens (account_id, created_at);

-- The cap, which the server checks first; this keeps a bug from going past
-- it.
CREATE TRIGGER api_tokens_at_most_10 BEFORE INSERT ON api_tokens
WHEN (SELECT count(*) FROM api_tokens WHERE account_id = NEW.account_id) >= 10
BEGIN
    SELECT RAISE(ABORT, 'an account has at most 10 tokens');
END;

-- Each `tokens` row, with a UUIDv7 from its creation time: 48 bits of Unix
-- milliseconds, the version 7, 12 random bits, the variant `10` and 62
-- random bits.
INSERT INTO api_tokens (id, account_id, name, hash, hint, source, created_at, last_used_at)
SELECT
    unhex(
        printf('%012X', t.created_at)
        || printf('%04X', 28672 | (random() & 4095))
        || printf('%04X', 32768 | (random() & 16383))
        || hex(randomblob(6))
    ),
    t.account_id,
    CASE
        WHEN a.kind = 'site' THEN 'Site key'
        WHEN t.source = 'v1' THEN 'Imported from v1'
        ELSE 'Default'
    END,
    t.hash,
    NULL,
    t.source,
    t.created_at,
    NULL
FROM tokens t
JOIN accounts a ON a.id = t.account_id;
