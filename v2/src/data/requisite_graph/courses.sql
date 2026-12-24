-- Each course with a requisite link either way: the newest term it was
-- offered in, how much of its requisites course-db read, their tree, its
-- number and the subjects it's listed under, each a code and an
-- abbreviation. The status is null for a course the newest catalog prints
-- no requisites for.
WITH linked AS (
  SELECT edge.course_id
  FROM current_course_requisite_edge AS edge
  UNION
  SELECT edge.required_course_id
  FROM current_course_requisite_edge AS edge
)

SELECT
  linked.course_id AS "course_id!: String",
  requisite.status AS "status?: String",
  requisite.tree AS "tree?: String",
  (
    SELECT MAX(term.term_code)
    FROM mv_course_terms AS term
    WHERE term.course_id = linked.course_id
  ) AS "newest_term?: i64",
  (
    SELECT course.course_number
    FROM courses AS course
    WHERE course.course_id = linked.course_id
  ) AS "number?: String",
  (
    SELECT JSON_GROUP_ARRAY(JSON_ARRAY(subject.subject_code, COALESCE(subject.abbreviation, '')))
    FROM course_listings AS listing
    INNER JOIN subjects AS subject ON listing.subject_code = subject.subject_code
    WHERE listing.course_id = linked.course_id
  ) AS "listings!: String"
FROM linked
LEFT JOIN current_course_requisite AS requisite ON linked.course_id = requisite.course_id
