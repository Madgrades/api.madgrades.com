SELECT instructor_id
FROM mv_course_instructor_terms
WHERE
  course_id = ?1
  AND term_code = ?2
ORDER BY instructor_id
