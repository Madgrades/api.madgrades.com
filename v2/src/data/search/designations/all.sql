-- Every course's labels on its Course Designation line in the newest Guide.
-- A course repeats a label only when the Guide prints it twice, which the
-- server reads as once.
SELECT
  designation.category AS "category!: String",
  designation.value AS "value!: String",
  designation.course_id AS "course_id!: String"
FROM current_course_designation AS designation
