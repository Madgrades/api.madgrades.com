-- An account has at most 3 tokens, not 10: one per app is the intent, and a
-- few apps cover a person's use. Accounts with more keep them; the trigger
-- only refuses new ones past the cap.
DROP TRIGGER api_tokens_at_most_10;

CREATE TRIGGER api_tokens_at_most_3 BEFORE INSERT ON api_tokens
WHEN (SELECT count(*) FROM api_tokens WHERE account_id = NEW.account_id) >= 3
BEGIN
    SELECT RAISE(ABORT, 'an account has at most 3 tokens');
END;
