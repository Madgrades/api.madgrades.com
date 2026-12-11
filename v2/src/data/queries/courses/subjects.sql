SELECT
  course_offering.course_id AS "course_id!",
  subject.subject_code AS "subject_code!"
FROM course_offerings AS course_offering
INNER JOIN offerings USING (course_offering_id)
INNER JOIN subjects AS subject USING (subject_code)
WHERE course_offering.course_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
GROUP BY course_offering.course_id, subject.subject_code
ORDER BY course_offering.course_id, subject.abbreviation
