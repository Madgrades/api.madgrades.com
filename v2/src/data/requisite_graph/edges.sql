-- Every requisite link in the newest catalog whose two courses course-db
-- matched: the course whose requisites name the other, and how.
SELECT
  edge.course_id AS "course_id!: String",
  edge.required_course_id AS "required_course_id!: String",
  edge.kind AS "kind!: String"
FROM current_course_requisite_edge AS edge
