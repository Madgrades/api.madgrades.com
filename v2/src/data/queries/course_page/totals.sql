-- The A to F grades over every term of each course with an ID in the JSON
-- array ?1 that has any.
SELECT
  course.course_id AS "course_id!: String",
  course.a_count,
  course.ab_count,
  course.b_count,
  course.bc_count,
  course.c_count,
  course.d_count,
  course.f_count
FROM mv_course AS course
WHERE course.course_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
