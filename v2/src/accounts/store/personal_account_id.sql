SELECT account_id AS "account_id: [u8; 16]"
FROM personal_accounts
WHERE github_id = ?1
