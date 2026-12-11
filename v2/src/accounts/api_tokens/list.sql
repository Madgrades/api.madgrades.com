SELECT
  id AS "id: [u8; 16]",
  name,
  source AS "source: TokenSource",
  hint,
  created_at,
  last_used_at
FROM api_tokens
WHERE account_id = ?1
ORDER BY id
