INSERT INTO course_recent_graded (course_id, graded)
SELECT
  course_term.course_id,
  SUM(
    course_term.a_count + course_term.ab_count + course_term.b_count + course_term.bc_count
    + course_term.c_count + course_term.d_count + course_term.f_count
  ) AS graded
FROM mv_course_terms AS course_term
WHERE
  course_term.term_code
  > (SELECT MAX(offering.term_code) FROM course_offerings AS offering) - ?1
GROUP BY course_term.course_id
