UPDATE personal_accounts
SET
  name = ?2,
  email = ?3
WHERE
  account_id = ?1
  AND github_login IS NULL
