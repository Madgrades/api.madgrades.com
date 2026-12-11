SELECT
  term_code,
  pdf_page_start,
  pdf_page_end,
  clean_csv_line_start,
  clean_csv_line_end,
  raw_csv_line_start,
  raw_csv_line_end
FROM mv_course_terms
WHERE
  course_id = ?1
  AND (
    pdf_page_start IS NOT NULL
    OR clean_csv_line_start IS NOT NULL
    OR raw_csv_line_start IS NOT NULL
  )
ORDER BY term_code
