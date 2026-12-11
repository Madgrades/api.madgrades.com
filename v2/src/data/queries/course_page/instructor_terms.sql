SELECT
  term_code,
  a_count AS a,
  ab_count AS ab,
  b_count AS b,
  bc_count AS bc,
  c_count AS c,
  d_count AS d,
  f_count AS f,
  s_count + u_count + cr_count + n_count + p_count + i_count + nw_count + nr_count
  + other_count AS non_letter
FROM mv_course_instructor_terms
WHERE
  course_id = ?1
  AND instructor_id = ?2
ORDER BY term_code
