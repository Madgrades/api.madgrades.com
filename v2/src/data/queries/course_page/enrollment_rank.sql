-- The course's rank on DAPIR's list of the 100 largest courses for the
-- newest academic year DAPIR has ranked, with the workbook it comes from,
-- and whether another course shares the rank: DAPIR gives tied courses the
-- same number.
SELECT
  enrollment.rank AS "rank!: i64",
  enrollment.students AS "students!: i64",
  edition.edition_id AS "edition_id!: String",
  edition.key AS "edition_key!: String",
  edition.url AS "edition_url!: String",
  workbook.path AS "path!: String",
  workbook.archive_commit AS "archive_commit!: String",
  workbook.asset_url AS "asset_url?: String",
  EXISTS(
    SELECT 1
    FROM current_enrollment_rank AS other
    WHERE
      other.entity_kind = 'course'
      AND other.period_id = enrollment.period_id
      AND other.scope = enrollment.scope
      AND other.rank = enrollment.rank
      AND other.entity_id != enrollment.entity_id
  ) AS "tied!: bool"
FROM current_enrollment_rank AS enrollment
INNER JOIN source_file AS workbook
  ON enrollment.source_file_id = workbook.source_file_id
INNER JOIN source_edition AS edition ON workbook.seq = edition.seq
WHERE
  enrollment.entity_kind = 'course'
  AND enrollment.entity_id = ?1
  AND enrollment.period_id = (
    SELECT ranked.period_id
    FROM current_enrollment_rank AS ranked
    INNER JOIN period ON ranked.period_id = period.period_id
    WHERE period.kind = 'academic_year'
    ORDER BY period.starts_on DESC
    LIMIT 1
  )
