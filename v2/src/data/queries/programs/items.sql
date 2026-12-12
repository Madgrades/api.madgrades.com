-- A program's requirement items' alternatives, in order, with where each was
-- printed.
SELECT
  item.group_number AS "group_number!: i64",
  item.item_number AS "item_number!: i64",
  item.courses AS "courses!: String",
  item.title AS "title?: String",
  item.credits_min AS "credits_min?: i64",
  item.credits_max AS "credits_max?: i64",
  item.source_page AS "page?: i64",
  item.source_column AS "column?: i64",
  edition.edition_id AS "edition_id!: String",
  edition.key AS "edition_key!: String",
  edition.url AS "edition_url!: String",
  pdf.path AS "path!: String",
  pdf.archive_commit AS "archive_commit!: String",
  pdf.asset_url AS "asset_url?: String"
FROM current_program_requirement_item AS item
INNER JOIN source_file AS pdf USING (source_file_id)
INNER JOIN source_edition AS edition ON pdf.seq = edition.seq
WHERE item.program_key = ?1
ORDER BY item.group_number, item.item_number, item.alternative
