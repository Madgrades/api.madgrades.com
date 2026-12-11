UPDATE api_tokens
SET last_used_at = MAX(COALESCE(last_used_at, 0), ?2)
WHERE
  id = ?1
  AND created_at <= ?2
