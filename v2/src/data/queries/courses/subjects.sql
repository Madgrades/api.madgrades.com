-- Every subject each course was ever listed under. A course has a row per
-- term and subject, so they're made distinct before the subjects are read.
WITH listed AS MATERIALIZED (
  SELECT DISTINCT
    course_offering.course_id,
    offering.subject_code
  FROM JSON_EACH(?1) AS ids
  CROSS JOIN course_offerings AS course_offering
    ON ids.value = course_offering.course_id
  CROSS JOIN offerings AS offering
    ON course_offering.course_offering_id = offering.course_offering_id
)

SELECT
  listed.course_id AS "course_id!",
  subject.subject_code AS "subject_code!"
FROM listed
INNER JOIN subjects AS subject ON listed.subject_code = subject.subject_code
ORDER BY listed.course_id, subject.abbreviation
