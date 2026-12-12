-- A program's requirement groups, in order, with where each was printed.
SELECT
  requirement_group.group_number AS "number!: i64",
  requirement_group.section AS "section!: String",
  requirement_group.label AS "label?: String",
  requirement_group.rule AS "rule?: String",
  requirement_group.rule_count AS "rule_count?: i64",
  requirement_group.credits_min AS "credits_min?: i64",
  requirement_group.credits_max AS "credits_max?: i64",
  requirement_group.source_page AS "page?: i64",
  requirement_group.source_column AS "column?: i64",
  edition.edition_id AS "edition_id!: String",
  edition.key AS "edition_key!: String",
  edition.url AS "edition_url!: String",
  pdf.path AS "path!: String",
  pdf.archive_commit AS "archive_commit!: String",
  pdf.asset_url AS "asset_url?: String"
FROM current_program_requirement_group AS requirement_group
INNER JOIN source_file AS pdf USING (source_file_id)
INNER JOIN source_edition AS edition ON pdf.seq = edition.seq
WHERE requirement_group.program_key = ?1
ORDER BY requirement_group.group_number
