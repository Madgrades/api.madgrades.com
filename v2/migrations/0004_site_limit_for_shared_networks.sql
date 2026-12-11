-- The site key's default limit is sized for a campus Wi-Fi or carrier NAT
-- address that many visitors share: 600 pages that refill at 6 a second
-- (9,600 calls, 96 a second). Site accounts still on the old default, 60
-- pages at 1 a second, move to it; a limit set by hand is kept.
UPDATE accounts
SET
  rate_burst = 9600,
  rate_per_second = 96,
  updated_at = CAST(UNIXEPOCH('subsec') * 1000 AS INTEGER)
WHERE
  kind = 'site'
  AND rate_burst = 960
  AND rate_per_second = 16;
