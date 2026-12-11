SELECT
  COALESCE(SUM(a_count), 0) AS "a!: i64",
  COALESCE(SUM(ab_count), 0) AS "ab!: i64",
  COALESCE(SUM(b_count), 0) AS "b!: i64",
  COALESCE(SUM(bc_count), 0) AS "bc!: i64",
  COALESCE(SUM(c_count), 0) AS "c!: i64",
  COALESCE(SUM(d_count), 0) AS "d!: i64",
  COALESCE(SUM(f_count), 0) AS "f!: i64",
  COALESCE(SUM(s_count), 0) AS "s!: i64",
  COALESCE(SUM(u_count), 0) AS "u!: i64",
  COALESCE(SUM(cr_count), 0) AS "cr!: i64",
  COALESCE(SUM(n_count), 0) AS "n!: i64",
  COALESCE(SUM(p_count), 0) AS "p!: i64",
  COALESCE(SUM(i_count), 0) AS "i!: i64",
  COALESCE(SUM(nw_count), 0) AS "nw!: i64",
  COALESCE(SUM(nr_count), 0) AS "nr!: i64",
  COALESCE(SUM(other_count), 0) AS "other!: i64",
  COUNT(a_count) AS "grade_reports!: i64"
FROM grades
WHERE term_code = ?1
