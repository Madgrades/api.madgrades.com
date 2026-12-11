UPDATE accounts
SET
  created_at = MIN(created_at, ?2),
  updated_at = ?3
WHERE id = ?1
