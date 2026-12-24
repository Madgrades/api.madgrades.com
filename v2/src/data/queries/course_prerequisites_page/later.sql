-- The current requisites of each course with an ID in the JSON array ?1:
-- their text, how much of it course-db read, the tree it read, and the
-- listings whose credit keeps a student out.
SELECT
  requisite.course_id AS "course_id!: String",
  requisite.text AS "text!: String",
  requisite.status AS "status!: String",
  requisite.tree AS "tree?: String",
  requisite.exclusions AS "exclusions?: String"
FROM current_course_requisite AS requisite
WHERE requisite.course_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
