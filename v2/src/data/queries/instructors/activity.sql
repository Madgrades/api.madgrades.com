SELECT
  totals.instructor_id AS "id!: String",
  totals.last_term_code AS "last_term_code?: i64",
  (
    SELECT COUNT(*)
    FROM mv_instructor_courses AS taught
    WHERE taught.instructor_id = totals.instructor_id
  ) AS "course_count!: i64"
FROM mv_instructor AS totals
WHERE totals.instructor_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
