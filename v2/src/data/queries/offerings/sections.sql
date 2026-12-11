SELECT
  offering.course_offering_id AS "offering!: String",
  COALESCE(section.section, '') AS "number!: String",
  COALESCE(section.component, '') AS "component!: String",
  COALESCE(section.session, '') AS "session!: String",
  MAX(section.combined_enrollment) AS "enrollment?: i64"
FROM offerings AS offering
INNER JOIN sections AS section
  ON
    offering.term_code = section.term_code
    AND offering.subject_code = section.subject_code
    AND offering.course_number = section.course_number
    AND offering.offer IS section.offer
WHERE offering.course_offering_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
GROUP BY 1, 2, 3, 4
ORDER BY 1, 2, 3, 4
