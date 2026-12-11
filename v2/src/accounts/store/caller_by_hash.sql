SELECT
  token.id AS "token: [u8; 16]",
  account.id AS "id: [u8; 16]",
  account.kind AS "kind: KindColumn",
  site.allowed_origin AS "origin?: Origin",
  account.rate_burst AS "rate_burst: NonZeroU32",
  account.rate_per_second AS "rate_per_second: NonZeroU32"
FROM api_tokens AS token
INNER JOIN accounts AS account
  ON token.account_id = account.id
LEFT JOIN site_accounts AS site
  ON account.id = site.account_id
WHERE token.hash = ?1
