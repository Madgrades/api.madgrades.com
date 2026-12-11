SELECT subject_code AS "subject_code!"
FROM course_listings
WHERE course_id = ?1
ORDER BY position
