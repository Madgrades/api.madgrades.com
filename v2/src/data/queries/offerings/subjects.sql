SELECT
  offering.course_offering_id AS "offering!",
  subject.subject_code AS "subject_code!"
FROM offerings AS offering
INNER JOIN subjects AS subject USING (subject_code)
WHERE offering.course_offering_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
ORDER BY offering.course_offering_id, subject.abbreviation
