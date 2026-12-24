WITH newest AS (
  SELECT MAX(term_code) AS code
  FROM course_offerings
),

newest_graded AS (
  SELECT MAX(term_code) AS code
  FROM grades
),

course_terms AS (
  SELECT
    course_id,
    term_code,
    a_count,
    ab_count,
    b_count,
    bc_count,
    c_count,
    d_count,
    f_count,
    term_code > (SELECT newest.code FROM newest) - ?2 AS recent,
    term_code > (SELECT newest_graded.code FROM newest_graded) - ?2 AS recently_graded
  FROM mv_course_terms
  WHERE course_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
),

term_totals AS (
  SELECT
    course_id,
    MAX(term_code) AS last_term_code,
    JSON_GROUP_ARRAY(term_code) FILTER (WHERE recent) AS recent_term_codes,
    COALESCE(
      SUM(a_count + ab_count + b_count + bc_count + c_count + d_count + f_count)
      FILTER (WHERE recent),
      0
    ) AS recent_graded,
    CASE
      WHEN MAX(recent)
        THEN COALESCE(
          SUM(a_count + ab_count + b_count + bc_count + c_count + d_count + f_count)
          FILTER (WHERE recently_graded),
          0
        )
      ELSE 0
    END AS recently_graded
  FROM course_terms
  GROUP BY course_id
)

SELECT
  totals.course_id AS "course_id!",
  totals.a_count,
  totals.ab_count,
  totals.b_count,
  totals.bc_count,
  totals.c_count,
  totals.d_count,
  totals.f_count,
  totals.s_count,
  totals.u_count,
  totals.cr_count,
  totals.n_count,
  totals.p_count,
  totals.i_count,
  totals.nw_count,
  totals.nr_count,
  totals.other_count,
  totals.grade_reports,
  term_totals.last_term_code AS "last_term_code!: i64",
  term_totals.recent_term_codes AS "recent_term_codes!: String",
  term_totals.recent_graded AS "recent_graded!: i64",
  term_totals.recently_graded AS "recently_graded!: i64"
FROM term_totals
INNER JOIN mv_course AS totals USING (course_id)
