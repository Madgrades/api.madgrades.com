SELECT DISTINCT
  offering.course_offering_id AS "offering!: String",
  COALESCE(meeting.section, '') AS "number!: String",
  COALESCE(meeting.component, '') AS "component!: String",
  COALESCE(meeting.session, '') AS "session!: String",
  meeting.start_time AS "start_time?: String",
  meeting.end_time AS "end_time?: String",
  meeting.mon AS "mon?: i64",
  meeting.tue AS "tue?: i64",
  meeting.wed AS "wed?: i64",
  meeting.thu AS "thu?: i64",
  meeting.fri AS "fri?: i64",
  meeting.sat AS "sat?: i64",
  meeting.sun AS "sun?: i64",
  COALESCE(meeting.facility, '') AS "facility!: String"
FROM offerings AS offering
INNER JOIN meetings AS meeting
  ON
    offering.term_code = meeting.term_code
    AND offering.subject_code = meeting.subject_code
    AND offering.course_number = meeting.course_number
    AND offering.offer IS meeting.offer
WHERE offering.course_offering_id IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)
ORDER BY 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14
