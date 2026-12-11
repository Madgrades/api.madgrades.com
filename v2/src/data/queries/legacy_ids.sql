SELECT
  id AS "id!",
  legacy_id AS "legacy_id!"
FROM legacy_ids
WHERE
  id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
  AND kind = ?2
ORDER BY id, legacy_id
