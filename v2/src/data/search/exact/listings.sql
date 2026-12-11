SELECT
  listing.course_id AS "course_id!: String",
  subject.subject_code AS "subject_code!: String",
  COALESCE(subject.abbreviation, '') AS "abbreviation!: String",
  COALESCE(subject.name, '') AS "name!: String"
FROM course_search
INNER JOIN course_listings AS listing
  ON course_search.course_id = listing.course_id
INNER JOIN subjects AS subject
  ON listing.subject_code = subject.subject_code
LEFT JOIN course_grades AS grades
  ON listing.course_id = grades.course_id
WHERE course_search MATCH ?1 -- noqa: RF02
ORDER BY COALESCE(grades.graded, 0) DESC, listing.course_id ASC, listing.position ASC
