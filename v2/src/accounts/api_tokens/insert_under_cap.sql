INSERT INTO api_tokens (id, account_id, name, hash, hint, source, created_at)
SELECT
  ?1 AS id,
  ?2 AS account_id,
  ?3 AS name,
  ?4 AS hash,
  ?5 AS hint,
  'v2' AS source,
  ?6 AS created_at
WHERE (
  SELECT COUNT(*)
  FROM api_tokens
  WHERE account_id = ?2
) < ?7
