-- The current requisites, as the catalog prints them, of each course with
-- an ID in the JSON array ?1 that has any.
SELECT
  requisite.course_id AS "course_id!: String",
  requisite.text AS "text!: String"
FROM current_course_requisite AS requisite
WHERE requisite.course_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
