SELECT
  instructor_id,
  display_name,
  a_count AS a,
  ab_count AS ab,
  b_count AS b,
  bc_count AS bc,
  c_count AS c,
  d_count AS d,
  f_count AS f,
  first_term_code,
  last_term_code
FROM mv_course_instructors
WHERE course_id = ?1
ORDER BY instructor_id
