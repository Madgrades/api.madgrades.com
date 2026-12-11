SELECT
  instructor.instructor_id AS "id!",
  COALESCE(instructor.name, '') AS "display_name!: String",
  COALESCE(grades.graded, 0) AS "graded!: i64",
  COALESCE(grades.grade_reports, 0) AS "grade_reports!: i64",
  grades.gpa AS "gpa?: f64",
  COALESCE(instructor.code, '') AS "code!: String"
FROM instructors AS instructor
LEFT JOIN instructor_grades AS grades USING (instructor_id)
WHERE instructor.instructor_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
