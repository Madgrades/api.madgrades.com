SELECT
  totals.subject_code AS "code!: String",
  totals.last_term_code AS "last_term_code?: i64",
  (
    SELECT COUNT(*)
    FROM mv_subject_courses AS listed
    WHERE listed.subject_code = totals.subject_code
  ) AS "course_count!: i64"
FROM mv_subject AS totals
WHERE totals.subject_code IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
