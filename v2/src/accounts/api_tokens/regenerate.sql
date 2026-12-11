UPDATE api_tokens
SET
  hash = ?3,
  hint = ?4,
  source = 'v2',
  created_at = ?5,
  last_used_at = NULL
WHERE
  id = ?1
  AND account_id = ?2
