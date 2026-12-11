SELECT
  subject.subject_code AS "code!",
  COALESCE(subject.display_name, subject.name, '') AS "display_name!: String",
  COALESCE(subject.abbreviation, '') AS "abbreviation!: String",
  COALESCE(grades.graded, 0) AS "graded!: i64",
  COALESCE(grades.grade_reports, 0) AS "grade_reports!: i64",
  grades.gpa AS "gpa?: f64"
FROM subjects AS subject
LEFT JOIN subject_grades AS grades USING (subject_code)
WHERE subject.subject_code IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
