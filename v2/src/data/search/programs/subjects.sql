-- Each subject's names as course search indexes them: its name, its
-- abbreviation (also written without spaces) and the aliases students type
-- for it, such as `cs` for COMP SCI; with how many grades it has given, which
-- ranks its programs as subject search ranks it.
SELECT
  subject_search.name AS "name!: String",
  subject_search.abbreviation AS "abbreviation!: String",
  subject_search.aliases AS "aliases?: String",
  COALESCE(grades.graded, 0) AS "graded!: i64"
FROM subject_search
LEFT JOIN subject_grades AS grades USING (subject_code)
