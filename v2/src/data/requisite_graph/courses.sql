-- Each course with a requisite link either way: the newest term it was
-- offered in, whether its requisites' tree names any course, its tree, its
-- number and the subjects it's listed under.
WITH linked AS (
  SELECT edge.course_id
  FROM current_course_requisite_edge AS edge
  UNION
  SELECT edge.required_course_id
  FROM current_course_requisite_edge AS edge
)

SELECT
  linked.course_id AS "course_id!: String",
  (
    SELECT MAX(term.term_code)
    FROM mv_course_terms AS term
    WHERE term.course_id = linked.course_id
  ) AS "newest_term?: i64",
  EXISTS(
    SELECT 1
    FROM current_course_requisite AS requisite
    CROSS JOIN JSON_TREE(requisite.tree) AS node
    WHERE
      requisite.course_id = linked.course_id
      AND node.key = 'type'
      AND node.atom = 'course'
  ) AS "names_course!: bool",
  (
    SELECT requisite.tree
    FROM current_course_requisite AS requisite
    WHERE requisite.course_id = linked.course_id
  ) AS "tree?: String",
  (
    SELECT course.course_number
    FROM courses AS course
    WHERE course.course_id = linked.course_id
  ) AS "number?: String",
  (
    SELECT JSON_GROUP_ARRAY(listing.subject_code)
    FROM course_listings AS listing
    WHERE listing.course_id = linked.course_id
  ) AS "subjects!: String"
FROM linked
