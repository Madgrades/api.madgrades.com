-- Each candidate listing's course, with its short code: the one most
-- recently taught under the subject with its abbreviation and its number,
-- as courses/lookup.sql finds one, for every candidate in one statement.
-- A candidate that names no course has no row.
WITH candidate AS (
  SELECT
    JSON_EXTRACT(wanted.value, '$[0]') AS position,
    JSON_EXTRACT(wanted.value, '$[1]') AS abbreviation,
    JSON_EXTRACT(wanted.value, '$[2]') AS number
  FROM JSON_EACH(?1) AS wanted
),

found AS (
  SELECT
    candidate.position,
    (
      SELECT course_offering.course_id
      FROM subjects AS subject
      CROSS JOIN offerings AS offering
        ON
          subject.subject_code = offering.subject_code
          AND offering.course_number = candidate.number
      INNER JOIN course_offerings AS course_offering USING (course_offering_id)
      WHERE subject.abbreviation = candidate.abbreviation
      ORDER BY offering.term_code DESC
      LIMIT 1
    ) AS course_id
  FROM candidate
)

SELECT
  found.position AS "position!: i64",
  course.course_id AS "course_id!: String",
  course.code AS "code!: String"
FROM found
INNER JOIN courses AS course USING (course_id)
