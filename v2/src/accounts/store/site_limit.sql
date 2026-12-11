SELECT
  account.id AS "id: [u8; 16]",
  account.rate_burst AS "rate_burst: NonZeroU32",
  account.rate_per_second AS "rate_per_second: NonZeroU32"
FROM site_accounts AS site
INNER JOIN accounts AS account
  ON site.account_id = account.id
WHERE site.allowed_origin = ?1
