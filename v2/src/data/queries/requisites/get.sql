-- A course's current requisites, or its current description without them
-- when the catalog prints none, with the PDF and edition that printed them.
SELECT
  requisite.text AS "text?: String",
  requisite.status AS "status?: String",
  requisite.tree AS "tree?: String",
  requisite.exclusions AS "exclusions?: String",
  COALESCE(requisite.source_page, description.source_page) AS "page?: i64",
  COALESCE(requisite.source_column, description.source_column) AS "column?: i64",
  since.edition_id AS "since_edition_id?: String",
  edition.edition_id AS "edition_id!: String",
  edition.key AS "edition_key!: String",
  edition.url AS "edition_url!: String",
  pdf.path AS "path!: String",
  pdf.archive_commit AS "archive_commit!: String",
  pdf.asset_url AS "asset_url?: String"
FROM current_course_description AS description
LEFT JOIN current_course_requisite AS requisite USING (course_id)
INNER JOIN source_file AS pdf
  ON pdf.source_file_id = COALESCE(requisite.source_file_id, description.source_file_id)
INNER JOIN source_edition AS edition ON pdf.seq = edition.seq
LEFT JOIN source_edition AS since ON requisite.tree_since_seq = since.seq
WHERE description.course_id = ?1
