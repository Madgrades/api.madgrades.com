-- Each candidate listing's course, with its short code: the one most
-- recently taught under the subject with its abbreviation and its number,
-- as courses/lookup.sql finds one, for every candidate in one statement.
-- The Guide drops ampersands and the spaces around them, so GENWS 101 is
-- GEN&WS 101: both sides are compared without either. offerings_listing
-- alone has what finds the newest offering, so only that one's course is
-- read. A candidate that names no course has no row.
WITH subject_key AS MATERIALIZED (
  SELECT
    subject.subject_code,
    REPLACE(REPLACE(subject.abbreviation, '&', ''), ' ', '') AS bare
  FROM subjects AS subject
),

candidate AS (
  SELECT
    JSON_EXTRACT(wanted.value, '$[0]') AS position,
    REPLACE(REPLACE(JSON_EXTRACT(wanted.value, '$[1]'), '&', ''), ' ', '') AS bare,
    JSON_EXTRACT(wanted.value, '$[2]') AS number
  FROM JSON_EACH(?1) AS wanted
),

found AS (
  SELECT
    candidate.position,
    (
      SELECT offering.course_offering_id
      FROM subject_key
      CROSS JOIN offerings AS offering
        ON
          subject_key.subject_code = offering.subject_code
          AND offering.course_number = candidate.number
      WHERE subject_key.bare = candidate.bare
      ORDER BY offering.term_code DESC
      LIMIT 1
    ) AS course_offering_id
  FROM candidate
)

SELECT
  found.position AS "position!: i64",
  course.course_id AS "course_id!: String",
  course.code AS "code!: String"
FROM found
INNER JOIN course_offerings AS course_offering
  ON found.course_offering_id = course_offering.course_offering_id
INNER JOIN courses AS course ON course_offering.course_id = course.course_id
