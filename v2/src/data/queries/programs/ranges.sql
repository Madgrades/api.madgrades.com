-- A program's course ranges, in order.
SELECT
  requirement_range.group_number AS "group_number!: i64",
  requirement_range.subject AS "subject!: String",
  requirement_range.from_number AS "first_number!: i64",
  requirement_range.to_number AS "last_number?: i64"
FROM current_program_requirement_range AS requirement_range
WHERE requirement_range.program_key = ?1
ORDER BY requirement_range.group_number, requirement_range.range_number
