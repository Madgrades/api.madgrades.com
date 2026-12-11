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
FROM mv_subject
WHERE subject_code = ?1
