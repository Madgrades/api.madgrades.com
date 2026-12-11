UPDATE api_tokens
SET
  hash = ?2,
  hint = ?3,
  created_at = ?4,
  last_used_at = CASE WHEN hash = ?2 AND last_used_at >= ?4 THEN last_used_at END
WHERE id = ?1
