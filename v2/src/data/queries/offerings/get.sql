SELECT
  course_offering.course_offering_id AS "id!",
  course_offering.course_id AS "course_id!",
  course_offering.term_code AS "term_code!",
  course_offering.course_number AS "number!",
  COALESCE(
    CASE WHEN course_offering.title = course.title THEN course.full_title END,
    course_offering.title,
    ''
  ) AS "title!: String"
FROM course_offerings AS course_offering
INNER JOIN courses AS course USING (course_id)
WHERE course_offering.course_offering_id = ?1
