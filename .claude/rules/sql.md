---
paths:
  - "**/*.sql"
  - "v2/src/**/*.rs"
---

# SQL

Every query follows [v2/docs/sql-style.md](../../v2/docs/sql-style.md):
Mozilla's SQL style guide for layout, sqlstyle.guide for naming, and the
house deviations for SQLite, FTS5 and sqlx (owner, 2026-12-11). In short:

- Upper-case keywords and functions; each clause at the left margin with
  its contents indented 2 spaces under it.
- Table aliases are words with `AS` (`course_listings AS listing`), joins
  name their type (`INNER JOIN`, `LEFT JOIN`), no `SELECT *`, CTEs instead
  of subqueries in `FROM`.
- Numbered parameters (`?1`, `?2`) when there's more than one.
- Keep sqlx's type overrides (`"course_id!: String"`).
- FTS5 tables aren't aliased; `course_search MATCH ?1 -- noqa: RF02`.
- A static query that doesn't fit on one line is a `.sql` file next to its
  module, read with `query_file!`; dynamic SQL stays in `QueryBuilder` with
  every request value bound.

Before pushing a `.sql` change, run `sqlfluff lint` from `v2/` (CI does,
with sqlfluff 4.5.0) and `cargo xtask prepare`.
