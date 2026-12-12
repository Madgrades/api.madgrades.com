-- Where each term's enrollment comes from: the DIR pages and CSV lines of
-- the course's sections that term, across all of its listings.
SELECT
  section.term_code,
  MIN(section.pdf_page) AS pdf_page_start,
  MAX(section.pdf_page) AS pdf_page_end,
  MIN(section.clean_csv_line) AS clean_csv_line_start,
  MAX(section.clean_csv_line) AS clean_csv_line_end,
  MIN(section.raw_csv_line) AS raw_csv_line_start,
  MAX(section.raw_csv_line) AS raw_csv_line_end
FROM course_offerings AS course_offering
INNER JOIN offerings AS offering
  ON course_offering.course_offering_id = offering.course_offering_id
INNER JOIN sections AS section
  ON
    offering.term_code = section.term_code
    AND offering.subject_code = section.subject_code
    AND offering.course_number = section.course_number
    AND offering.offer IS section.offer
WHERE
  course_offering.course_id = ?1
  AND (
    section.pdf_page IS NOT NULL
    OR section.clean_csv_line IS NOT NULL
    OR section.raw_csv_line IS NOT NULL
  )
GROUP BY section.term_code
ORDER BY section.term_code
