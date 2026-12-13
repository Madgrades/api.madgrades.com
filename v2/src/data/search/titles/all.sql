-- Every course's title, the full title if it has one, for exact titles.
SELECT
  course.course_id AS "course_id!: String",
  COALESCE(course.full_title, course.title, '') AS "title!: String"
FROM courses AS course
