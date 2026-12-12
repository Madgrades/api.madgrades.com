-- The newest Guide edition that printed any course's current requisites,
-- with its PDF.
SELECT
  edition.edition_id AS "edition_id!: String",
  edition.key AS "edition_key!: String",
  edition.url AS "edition_url!: String",
  pdf.path AS "path!: String",
  pdf.archive_commit AS "archive_commit!: String",
  pdf.asset_url AS "asset_url?: String"
FROM current_course_requisite AS requisite
INNER JOIN source_file AS pdf ON requisite.source_file_id = pdf.source_file_id
INNER JOIN source_edition AS edition ON pdf.seq = edition.seq
ORDER BY edition.seq DESC
LIMIT 1
