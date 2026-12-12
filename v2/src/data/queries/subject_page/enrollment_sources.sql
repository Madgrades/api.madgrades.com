-- Where each term's subject enrollment comes from: the DIR pages and CSV
-- lines of the subject's own listings that term. A cross-listed course's
-- other listings sit under their own subjects, far away in the report, so
-- the range covers the subject's part of it.
SELECT
  section.term_code,
  MIN(section.pdf_page) AS pdf_page_start,
  MAX(section.pdf_page) AS pdf_page_end,
  MIN(section.clean_csv_line) AS clean_csv_line_start,
  MAX(section.clean_csv_line) AS clean_csv_line_end,
  MIN(section.raw_csv_line) AS raw_csv_line_start,
  MAX(section.raw_csv_line) AS raw_csv_line_end
FROM offerings AS listing
INNER JOIN sections AS section
  ON
    listing.term_code = section.term_code
    AND listing.subject_code = section.subject_code
    AND listing.course_number = section.course_number
    AND listing.offer IS section.offer
WHERE
  listing.subject_code = ?1
  AND (
    section.pdf_page IS NOT NULL
    OR section.clean_csv_line IS NOT NULL
    OR section.raw_csv_line IS NOT NULL
  )
GROUP BY section.term_code
ORDER BY section.term_code
