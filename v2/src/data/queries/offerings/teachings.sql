SELECT DISTINCT
  offering.course_offering_id AS "offering!: String",
  COALESCE(teaching.section, '') AS "number!: String",
  COALESCE(teaching.component, '') AS "component!: String",
  COALESCE(teaching.session, '') AS "session!: String",
  teaching.instructor_id AS "instructor_id!"
FROM offerings AS offering
INNER JOIN teachings AS teaching
  ON
    offering.term_code = teaching.term_code
    AND offering.subject_code = teaching.subject_code
    AND offering.course_number = teaching.course_number
    AND offering.offer IS teaching.offer
WHERE offering.course_offering_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
ORDER BY 1, 2, 3, 4, 5
