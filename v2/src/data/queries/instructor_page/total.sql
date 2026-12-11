SELECT
  a_count AS a,
  ab_count AS ab,
  b_count AS b,
  bc_count AS bc,
  c_count AS c,
  d_count AS d,
  f_count AS f,
  first_term_code,
  last_term_code
FROM mv_instructor
WHERE instructor_id = ?1
