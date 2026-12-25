-- Each course with a requisite link either way, and each that enough
-- students took for a subject's first courses (?1 or more A to F grades in
-- the academic year up to the newest term with grades, numbered ?2 up to
-- ?3): the newest term it was offered in, how much of its requisites
-- course-db read, their tree, its number and title, its language and honors
-- designations, those students and the subjects it's listed under, each a
-- code and an abbreviation. The status is null for a course the newest
-- catalog prints no requisites for.
WITH linked AS (
  SELECT edge.course_id
  FROM current_course_requisite_edge AS edge
  UNION
  SELECT edge.required_course_id
  FROM current_course_requisite_edge AS edge
),

last_year AS (
  SELECT
    term.course_id,
    SUM(
      term.a_count + term.ab_count + term.b_count + term.bc_count
      + term.c_count + term.d_count + term.f_count
    ) AS graded
  FROM mv_course_terms AS term
  WHERE term.term_code > (SELECT MAX(report.term_code) FROM grades AS report) - 10
  GROUP BY term.course_id
),

loaded AS (
  SELECT linked.course_id
  FROM linked
  UNION
  SELECT course.course_id
  FROM last_year
  INNER JOIN courses AS course ON last_year.course_id = course.course_id
  WHERE
    last_year.graded >= ?1
    AND CAST(course.course_number AS INTEGER) >= ?2
    AND CAST(course.course_number AS INTEGER) < ?3
)

SELECT
  course.course_id AS "course_id!: String",
  course.course_id IN (SELECT linked.course_id FROM linked) AS "linked!: bool",
  requisite.status AS "status?: String",
  requisite.tree AS "tree?: String",
  (
    SELECT MAX(term.term_code)
    FROM mv_course_terms AS term
    WHERE term.course_id = course.course_id
  ) AS "newest_term?: i64",
  course.course_number AS "number?: String",
  COALESCE(course.full_title, course.title, '') AS "title!: String",
  COALESCE(last_year.graded, 0) AS "graded!: i64",
  (
    SELECT JSON_GROUP_ARRAY(designation.value)
    FROM current_course_designation AS designation
    WHERE
      designation.course_id = course.course_id
      AND designation.category IN ('Frgn Lang', 'Honors')
  ) AS "designations!: String",
  (
    SELECT JSON_GROUP_ARRAY(JSON_ARRAY(subject.subject_code, COALESCE(subject.abbreviation, '')))
    FROM course_listings AS listing
    INNER JOIN subjects AS subject ON listing.subject_code = subject.subject_code
    WHERE listing.course_id = course.course_id
  ) AS "listings!: String"
FROM loaded
INNER JOIN courses AS course ON loaded.course_id = course.course_id
LEFT JOIN last_year ON loaded.course_id = last_year.course_id
LEFT JOIN current_course_requisite AS requisite ON loaded.course_id = requisite.course_id
