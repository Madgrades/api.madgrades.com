SELECT
  course_id AS "course_id!",
  SUM(a_count + ab_count + b_count + bc_count + c_count + d_count + f_count)
    AS "graded!: i64"
FROM mv_course_terms
WHERE
  course_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
  AND term_code = ?2
GROUP BY course_id
