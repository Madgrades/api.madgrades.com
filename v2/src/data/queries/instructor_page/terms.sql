SELECT
  term_code,
  a_count AS a,
  ab_count AS ab,
  b_count AS b,
  bc_count AS bc,
  c_count AS c,
  d_count AS d,
  f_count AS f
FROM mv_instructor_terms
WHERE instructor_id = ?1
ORDER BY term_code
