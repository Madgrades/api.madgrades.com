WITH newest AS (
  SELECT
    (SELECT MAX(offering.term_code) FROM course_offerings AS offering) AS offered,
    (SELECT MAX(report.term_code) FROM grades AS report) AS graded
)

INSERT INTO course_recent_graded (course_id, graded)
SELECT
  course_term.course_id,
  COALESCE(
    SUM(
      course_term.a_count + course_term.ab_count + course_term.b_count + course_term.bc_count
      + course_term.c_count + course_term.d_count + course_term.f_count
    )
    FILTER (WHERE course_term.term_code > newest.graded - ?1),
    0
  ) AS graded
FROM mv_course_terms AS course_term
CROSS JOIN newest
WHERE
  course_term.term_code
  > MIN(newest.offered, COALESCE(newest.graded, newest.offered)) - ?1
GROUP BY course_term.course_id
HAVING MAX(course_term.term_code) > newest.offered - ?1
