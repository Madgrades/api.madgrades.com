-- The subjects each course with an ID in the JSON array ?1 was listed under
-- in its latest term, the one most students took it under first.
SELECT
  listing.course_id AS "course_id!: String",
  listing.subject_code AS "subject_code!: String"
FROM course_listings AS listing
WHERE listing.course_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
ORDER BY listing.course_id ASC, listing.position ASC
