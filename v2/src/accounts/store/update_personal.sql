UPDATE personal_accounts
SET
  github_login = ?2,
  name = ?3,
  email = ?4
WHERE account_id = ?1
