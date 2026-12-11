SELECT account_id AS "account_id: [u8; 16]"
FROM site_accounts
WHERE allowed_origin = ?1
