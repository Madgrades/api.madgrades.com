-- Each subject's names: its name as course search indexes it, its
-- abbreviation and the aliases students type for it, such as `cs` for
-- COMP SCI; with how many grades it has given, which ranks its programs as
-- subject search ranks it.
SELECT
  subject_search.name AS "name!: String",
  subject.abbreviation AS "abbreviation!: String",
  subject_search.aliases AS "aliases?: String",
  COALESCE(grades.graded, 0) AS "graded!: i64"
FROM subject_search
INNER JOIN subjects AS subject USING (subject_code)
LEFT JOIN subject_grades AS grades USING (subject_code)
ORDER BY subject_search.subject_code
