-- The labels on the course's Course Designation line in the newest Guide, in
-- printed order, with the course's catalog listing and the PDF that prints
-- them.
SELECT
  designation.category AS "category!: String",
  designation.value AS "value!: String",
  designation.section_specific AS "section_specific!: i64",
  description.catalog_code AS "catalog_code!: String",
  designation.source_page AS "page?: i64",
  designation.source_column AS "column?: i64",
  edition.edition_id AS "edition_id!: String",
  edition.key AS "edition_key!: String",
  edition.url AS "edition_url!: String",
  pdf.path AS "path!: String",
  pdf.archive_commit AS "archive_commit!: String",
  pdf.asset_url AS "asset_url?: String"
FROM current_course_designation AS designation
INNER JOIN current_course_description AS description
  ON designation.course_id = description.course_id
INNER JOIN source_file AS pdf ON designation.source_file_id = pdf.source_file_id
INNER JOIN source_edition AS edition ON pdf.seq = edition.seq
WHERE designation.course_id = ?1
ORDER BY designation.position
