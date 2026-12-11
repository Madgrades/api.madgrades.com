-- A section's enrollment counts each listing once: a listing's offers repeat
-- its section with the same count, so it takes their largest. It sums
-- total_enrollment, not combined_enrollment, which is blank unless the
-- section is combined and also counts other courses that meet with it.
WITH listing_sections AS (
  SELECT
    offering.course_offering_id AS offering,
    section.subject_code,
    COALESCE(section.section, '') AS number,
    COALESCE(section.component, '') AS component,
    COALESCE(section.session, '') AS session,
    MAX(section.total_enrollment) AS enrollment
  FROM offerings AS offering
  INNER JOIN sections AS section
    ON
      offering.term_code = section.term_code
      AND offering.subject_code = section.subject_code
      AND offering.course_number = section.course_number
      AND offering.offer IS section.offer
  WHERE offering.course_offering_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
  GROUP BY 1, 2, 3, 4, 5
)

SELECT
  offering AS "offering!: String",
  number AS "number!: String",
  component AS "component!: String",
  session AS "session!: String",
  SUM(enrollment) AS "enrollment?: i64"
FROM listing_sections
GROUP BY 1, 2, 3, 4
ORDER BY 1, 2, 3, 4
