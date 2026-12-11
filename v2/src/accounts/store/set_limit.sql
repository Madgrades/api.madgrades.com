UPDATE accounts
SET
  rate_burst = ?2,
  rate_per_second = ?3,
  updated_at = ?4
WHERE id = ?1
