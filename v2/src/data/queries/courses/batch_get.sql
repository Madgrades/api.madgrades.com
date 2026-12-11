SELECT
  course.course_id AS "id!",
  COALESCE(course.course_number, '') AS "number!: String",
  COALESCE(course.full_title, course.title, '') AS "title!: String",
  COALESCE(grades.graded, 0) AS "graded!: i64",
  COALESCE(grades.grade_reports, 0) AS "grade_reports!: i64",
  grades.gpa AS "gpa?: f64",
  course.code AS "code!"
FROM courses AS course
LEFT JOIN course_grades AS grades USING (course_id)
WHERE course.course_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
