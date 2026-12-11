SELECT
  personal.account_id AS "account_id: [u8; 16]",
  (
    SELECT token.id
    FROM api_tokens AS token
    WHERE
      token.account_id = personal.account_id
      AND token.source = 'v1'
  ) AS "v1_token: [u8; 16]",
  (
    SELECT COUNT(*)
    FROM api_tokens AS token
    WHERE token.account_id = personal.account_id
  ) AS "tokens!: i64"
FROM personal_accounts AS personal
WHERE personal.github_id = ?1
