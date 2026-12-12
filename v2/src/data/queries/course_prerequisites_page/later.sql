-- The current requisites of each course with an ID in the JSON array ?1:
-- how much of them course-db read, and the tree it read.
SELECT
  requisite.course_id AS "course_id!: String",
  requisite.status AS "status!: String",
  requisite.tree AS "tree?: String"
FROM current_course_requisite AS requisite
WHERE requisite.course_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
