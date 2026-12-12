-- The students enrolled in a subject's courses in each term, from the DIRs.
-- Each course offering with a listing under the subject that term counts
-- once, with every listing's sections, so a cross-listed course counts all
-- of its students and a course listed twice under the subject counts once.
-- An offering's students are its largest component's sum: a student
-- enrolls in one section of each component. A listing's offers repeat its
-- section with the same count, so each listing's section takes their
-- largest, as the course offerings' sections do.
WITH subject_offerings AS (
  SELECT DISTINCT
    listing.course_offering_id,
    listing.term_code
  FROM offerings AS listing
  WHERE listing.subject_code = ?1
),

listing_sections AS (
  SELECT
    subject_offering.course_offering_id,
    section.subject_code,
    COALESCE(section.section, '') AS number,
    COALESCE(section.component, '') AS component,
    COALESCE(section.session, '') AS session,
    MAX(section.total_enrollment) AS enrollment
  FROM subject_offerings AS subject_offering
  -- CROSS JOIN keeps this order, so only the subject's offerings are read.
  CROSS JOIN offerings AS offering
  INNER JOIN sections AS section
    ON
      offering.term_code = section.term_code
      AND offering.subject_code = section.subject_code
      AND offering.course_number = section.course_number
      AND offering.offer IS section.offer
  WHERE subject_offering.course_offering_id = offering.course_offering_id
  GROUP BY 1, 2, 3, 4, 5
),

components AS (
  SELECT
    course_offering_id,
    component,
    SUM(enrollment) AS students
  FROM listing_sections
  GROUP BY 1, 2
),

offering_students AS (
  SELECT
    course_offering_id,
    MAX(students) AS students
  FROM components
  GROUP BY 1
)

SELECT
  subject_offering.term_code AS "term_code!: i64",
  SUM(offering_student.students) AS "students?: i64"
FROM subject_offerings AS subject_offering
LEFT JOIN offering_students AS offering_student
  ON subject_offering.course_offering_id = offering_student.course_offering_id
GROUP BY 1
ORDER BY 1
