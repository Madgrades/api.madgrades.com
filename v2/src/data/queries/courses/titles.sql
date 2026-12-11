SELECT
  course_offering.course_id AS "course_id!",
  COALESCE(
    CASE WHEN course_offering.title = course.title THEN course.full_title END,
    course_offering.title
  ) AS "title!: String"
FROM course_offerings AS course_offering
INNER JOIN courses AS course USING (course_id)
WHERE
  course_offering.course_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
  AND course_offering.title != ''
GROUP BY course_offering.course_id, "title!: String"
ORDER BY
  course_offering.course_id ASC,
  MAX(course_offering.term_code) DESC,
  "title!: String" ASC
