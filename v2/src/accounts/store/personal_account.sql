SELECT
  personal.github_id,
  personal.github_login AS "github_login!",
  personal.name,
  personal.email,
  account.rate_burst AS "rate_burst: NonZeroU32",
  account.rate_per_second AS "rate_per_second: NonZeroU32",
  account.created_at
FROM accounts AS account
-- This order of ON's sides has SQLite read accounts first, by the ID.
INNER JOIN personal_accounts AS personal
  ON personal.account_id = account.id -- noqa: ST09
WHERE
  account.id = ?1
  AND personal.github_login IS NOT NULL
