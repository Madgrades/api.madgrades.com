# SQL style

Every query the server runs follows this guide. Layout follows
[Mozilla's SQL style guide](https://docs.telemetry.mozilla.org/concepts/sql_style)
and naming follows [sqlstyle.guide](https://www.sqlstyle.guide), with the
deviations below that SQLite, FTS5 and sqlx need. sqlfluff checks the `.sql`
files in CI with `v2/.sqlfluff`; run it before you push:

```sh
pip install sqlfluff==4.5.0
cd v2 && sqlfluff lint
```

`sqlfluff fix` rewrites most of what lint reports.

## Why these two

Mozilla's layout puts each clause keyword at the left margin and its
contents indented under it. sqlfluff can check and fix that, and a change
to one line of a query is a one-line diff. sqlstyle.guide's "river"
alignment (keywords right-aligned so their contents share a column) can't be
checked by any linter, and renaming one keyword re-indents the whole query,
so it's not used. sqlstyle.guide's naming rules are the more complete, and
Mozilla's guide is itself based on them.

## Layout

- Keywords and function names in upper case: `SELECT`, `COALESCE`,
  `JSON_EACH`, `NULL`, `TRUE`. Identifiers in lower case.
- Each clause (`WITH`, `SELECT`, `FROM`, each join, `WHERE`, `GROUP BY`,
  `HAVING`, `ORDER BY`, `LIMIT`) starts a line at the query's left margin.
  Its contents go on the lines under it, indented 2 spaces, one select
  target per line with the comma at the end. A clause with a single short
  item can keep it on the keyword's line: `FROM courses`, `LIMIT 1`.
- A join's `ON` goes on the next line, indented 2 under the join.
- Several `WHERE` or `ON` conditions go one per line, each line after the
  first starting with `AND` or `OR`.
- A parenthesis that spans lines ends its first line; its contents are
  indented one level, and the closing parenthesis lines up with the line
  that opened it.
- Lines are at most 100 characters.

```sql
SELECT
  listing.course_id AS "course_id!: String",
  COALESCE(subject.name, '') AS "name!: String"
FROM course_search
INNER JOIN course_listings AS listing
  ON course_search.course_id = listing.course_id
LEFT JOIN course_grades AS grades
  ON listing.course_id = grades.course_id
WHERE course_search MATCH ?1 -- noqa: RF02
ORDER BY COALESCE(grades.graded, 0) DESC, listing.course_id ASC
```

## Be explicit

- Every alias has `AS`, for tables and for columns.
- Every join names its type: `INNER JOIN`, `LEFT JOIN`, `CROSS JOIN`. No
  comma joins. `USING (course_id)` is fine where both tables name the key
  the same.
- An `ORDER BY` with any direction gives every column's direction.
- No `SELECT *` in a query the server runs: name the columns, so a new
  column in course-db can't change what a query returns. Tests may use it,
  and so may a CTE that passes a table's rows through to a query that
  names the columns it reads (the grade queries' `scope`).
- A static query numbers its parameters (`?1`, `?2`), and the Rust call
  passes them in that order. A dynamic fragment uses `?`, which
  `QueryBuilder` replaces with the next bound value.
- Common table expressions (`WITH`) instead of subqueries in `FROM` and
  joins. A subquery that reads one list, such as
  `IN (SELECT ids.value FROM JSON_EACH(?1) AS ids)`, or a scalar subquery
  in the select list is fine.
- Name `GROUP BY` and `ORDER BY` columns, or use their positions; don't mix
  the two in one clause.

## Naming (sqlstyle.guide)

- Tables and columns: lower-case `snake_case`, letters, digits and `_`,
  starting with a letter. Tables are plural or collective (`courses`,
  `grades`); columns are singular (`course_id`, `term_code`). No `tbl_` or
  type prefixes.
- Uniform suffixes for kinds of column: `_id`, `_code`, `_count`, `_at`
  (a time), `_name`.
- A table alias is a word for one of its rows, at least 3 letters:
  `course_listings AS listing`, `subjects AS subject`,
  `course_grades AS grades`, `course_offerings AS course_offering`. A query
  that reads one table doesn't alias it.

## Deviations for SQLite, FTS5 and sqlx

- **sqlx type overrides stay.** A column alias such as
  `"course_id!: String"`, `"gpa?: f64"` or `"id: [u8; 16]"` tells sqlx the
  column's nullability or Rust type, so it is a quoted identifier with
  characters a plain name can't have. sqlfluff's special-character check
  ignores quoted identifiers for this.
- **FTS5 tables aren't aliased, and `MATCH` names the table**:
  `course_search MATCH ?1`. SQLite resolves the table's name as its hidden
  column, which sqlfluff reads as an unqualified column, so the line ends in
  `-- noqa: RF02`.
- **Function names are upper case**, which Mozilla's guide leaves to the
  identifier rules; one case for every built-in word is easier to keep.
- **Indentation is 2 spaces**, as in Mozilla's examples.
- **`JOIN` and its table share a line.** Mozilla puts the table on the next
  line; one line per join keeps short queries short, and sqlfluff accepts
  both, so pick this one.
- Mozilla's BigQuery and Presto notes (`UNNEST`, grouping by aliases) don't
  apply to SQLite.

## Restyling a query

Restyling must not change what SQLite does. Compare `EXPLAIN QUERY PLAN`
before and after on a course-db release: even the order of an `ON`
condition's sides can change which table SQLite reads first. Where the
guide's order would, keep the old one and end the line with
`-- noqa: ST09`, with a comment saying why.

## Where SQL lives

- A static query that doesn't fit on one line of its Rust call is a `.sql`
  file read with `sqlx::query_file!`, `query_file_as!` or
  `query_file_scalar!`. The file sits in the folder named for the Rust
  module that runs it, such as `src/data/queries/course_page/terms.sql`
  for `course_page.rs`, and is named for what it reads or does.
- A statement that fits on one line
  (`DELETE FROM api_tokens WHERE id = ?1`) stays an inline literal, written
  to the same rules. So do tests' queries; their setup and helper SQL
  (inserts, the budget test's worst-input lookups) is exempt.
- `src/data/redact.rs` keeps course-db's own queries for its materialized
  views word for word, so they can be checked against course-db's source;
  they're exempt.
- SQL that depends on a request (a List's filters and order, search's
  matches) is built with `QueryBuilder` from fixed strings in the Rust
  code, every value from the request bound as a parameter, never
  formatted into the string. The fragments follow the same case, alias and
  join rules; their layout is one line per fragment.
- SQL a macro pastes together (the grade queries' scopes) stays inline:
  `query_file!` reads one whole file, and a file per combination would
  repeat the shared parts.
- sqlfluff checks only `.sql` files, so inline and dynamic SQL is held to
  the guide in review. Merged migrations are never edited, so
  `.sqlfluffignore` skips `migrations/`; a new migration follows the
  guide, though sqlfluff doesn't check it. It also skips the generated
  course-db fixture in `tests/fixtures/`.
