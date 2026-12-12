-- programs.rs's SELECT for one program, with the macros' type overrides.
SELECT
  program.program_key AS "key!: String",
  program.name AS "display_name!: String",
  program.kind AS "kind!: String",
  program.degree AS "degree?: String",
  program.qualifier AS "qualifier?: String",
  program.parent_key AS "parent_key?: String",
  program.option_name AS "option_title?: String",
  program.found AS "found!: i64",
  program.cip_code AS "cip_code?: String",
  program.cip_status AS "cip_status?: String",
  program.cip_reason AS "cip_reason?: String",
  program.source_page AS "page?: i64",
  edition.edition_id AS "edition_id!: String",
  edition.key AS "edition_key!: String",
  edition.url AS "edition_url!: String",
  pdf.path AS "path!: String",
  pdf.archive_commit AS "archive_commit!: String",
  pdf.asset_url AS "asset_url?: String"
FROM current_program AS program
INNER JOIN source_file AS pdf USING (source_file_id)
INNER JOIN source_edition AS edition ON pdf.seq = edition.seq
WHERE program.program_key = ?1
