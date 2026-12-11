SELECT
  instructor.instructor_id AS "id!",
  COALESCE(instructor.name, '') AS "display_name!: String",
  COALESCE(instructor.code, '') AS "code!: String",
  totals.first_term_code AS "first_term_code?: i64",
  totals.last_term_code AS "last_term_code?: i64"
FROM instructors AS instructor
LEFT JOIN mv_instructor AS totals USING (instructor_id)
WHERE instructor.instructor_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
