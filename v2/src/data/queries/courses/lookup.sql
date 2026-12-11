SELECT course_offering.course_id AS "course_id!"
FROM subjects AS subject
INNER JOIN offerings AS offering
  ON
    subject.subject_code = offering.subject_code
    AND offering.course_number = ?2
INNER JOIN course_offerings AS course_offering USING (course_offering_id)
WHERE
  LOWER(REPLACE(REPLACE(REPLACE(subject.abbreviation, ' ', ''), '-', ''), '&', '')) = ?1
ORDER BY offering.term_code DESC
LIMIT 1
