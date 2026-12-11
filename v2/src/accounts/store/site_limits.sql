SELECT
  site.allowed_origin AS "origin: Origin",
  account.rate_burst AS "rate_burst: NonZeroU32",
  account.rate_per_second AS "rate_per_second: NonZeroU32"
FROM site_accounts AS site
INNER JOIN accounts AS account
  ON site.account_id = account.id
ORDER BY site.allowed_origin
