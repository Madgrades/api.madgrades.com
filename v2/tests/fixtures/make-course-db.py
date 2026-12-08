#!/usr/bin/env python3
"""Writes course-db.sql, the tests' course data, from a course-db release.

The fixture is a small slice of a real course-db.sqlite: its schema unchanged,
and the rows of a few courses in two terms, with their subjects, instructors,
sections, meetings, grades, legacy IDs and search rows. The grade totals
and the materialized views are recomputed from the slice with course-db's own
queries, so they agree with its grade rows.

    gh release download -R Madgrades/madgrades-course-db -p course-db.sqlite.gz -D /tmp/release
    gunzip /tmp/release/course-db.sqlite.gz
    tests/fixtures/make-course-db.py /tmp/release/course-db.sqlite <release tag>

Run it from v2/. It needs Python's sqlite3 with FTS5, which most builds have.
"""

import sqlite3
import sys
from pathlib import Path

OUT = Path(__file__).with_name("course-db.sql")

TERMS = (1244, 1252)

# Listings, by subject abbreviation and number, whose courses the fixture has.
# COMP SCI 252 is cross-listed with E C E 252, the MATH courses share words for
# search, and INTL BUS 365 has an offering with a legacy ID.
LISTINGS = [
    ("COMP SCI", "252"),
    ("COMP SCI", "300"),
    ("COMP SCI", "400"),
    ("COMP SCI", "540"),
    ("MATH", "221"),
    ("MATH", "222"),
    ("MATH", "340"),
    ("HISTORY", "101"),
    ("SPANISH", "102"),
    ("INTL BUS", "365"),
]

# course-db's Aggregates, which compute the grade totals.
GRADED = "a_count + ab_count + b_count + bc_count + c_count + d_count + f_count"
POINTS = (
    "a_count * 4.0 + ab_count * 3.5 + b_count * 3.0 + bc_count * 2.5 + c_count * 2.0"
    " + d_count * 1.0"
)
TOTALS = (
    f"SUM({GRADED}) AS graded, COUNT(*) AS grade_reports, "
    f"SUM({POINTS}) / NULLIF(SUM({GRADED}), 0) AS gpa"
)
# Each totals table, its key, the table of what it totals, and the totals of
# those with grade rows. Every resource has a row, with 0, 0 and NULL without
# grades.
AGGREGATES = [
    (
        "course_grades",
        "course_id",
        "courses",
        f"SELECT o.course_id, {TOTALS} FROM grades g "
        "JOIN course_offerings o USING (course_offering_id) WHERE g.a_count IS NOT NULL "
        "GROUP BY o.course_id",
    ),
    (
        "subject_grades",
        "subject_code",
        "subjects",
        f"SELECT subject_code, {TOTALS} FROM grades "
        "WHERE a_count IS NOT NULL GROUP BY subject_code",
    ),
    (
        "instructor_grades",
        "instructor_id",
        "instructors",
        f"SELECT t.instructor_id, {TOTALS} FROM grades g "
        "JOIN (SELECT DISTINCT term_code, subject_code, course_number, section, instructor_id "
        "FROM teachings) t USING (term_code, subject_code, course_number, section) "
        "WHERE g.a_count IS NOT NULL GROUP BY t.instructor_id",
    ),
]

# A listing's rows in course-data's tables, by its term, subject, number and offer.
LISTING_ROWS = (
    "SELECT x.* FROM src.{table} x JOIN offerings o ON x.term_code = o.term_code "
    "AND x.subject_code = o.subject_code AND x.course_number = o.course_number "
    "AND x.offer IS o.offer"
)

# Each table's rows, in the order they're written, selected from the release
# into the fixture.
ROWS = [
    (
        "course_offerings",
        "SELECT co.* FROM src.course_offerings co WHERE co.term_code IN ({terms}) "
        "AND co.course_id IN (SELECT co2.course_id FROM src.course_offerings co2 "
        "JOIN src.offerings o USING (course_offering_id) "
        "JOIN src.subjects s USING (subject_code) "
        "WHERE co2.term_code IN ({terms}) AND (s.abbreviation, o.course_number) IN ({listings}))",
    ),
    (
        "courses",
        "SELECT * FROM src.courses WHERE course_id IN (SELECT course_id FROM course_offerings)",
    ),
    (
        "offerings",
        "SELECT * FROM src.offerings "
        "WHERE course_offering_id IN (SELECT course_offering_id FROM course_offerings)",
    ),
    ("sections", LISTING_ROWS.format(table="sections")),
    ("meetings", LISTING_ROWS.format(table="meetings")),
    ("teachings", LISTING_ROWS.format(table="teachings")),
    (
        "grades",
        "SELECT * FROM src.grades "
        "WHERE course_offering_id IN (SELECT course_offering_id FROM course_offerings)",
    ),
    (
        "subjects",
        "SELECT * FROM src.subjects WHERE subject_code IN (SELECT subject_code FROM offerings)",
    ),
    (
        "instructors",
        "SELECT * FROM src.instructors "
        "WHERE instructor_id IN (SELECT instructor_id FROM teachings)",
    ),
    (
        "legacy_ids",
        "SELECT * FROM src.legacy_ids WHERE id IN (SELECT course_id FROM courses) "
        "OR id IN (SELECT course_offering_id FROM course_offerings)",
    ),
    (
        "course_codes",
        "SELECT * FROM src.course_codes WHERE course_id IN (SELECT course_id FROM courses)",
    ),
    (
        "instructor_codes",
        "SELECT * FROM src.instructor_codes "
        "WHERE instructor_id IN (SELECT instructor_id FROM instructors)",
    ),
    (
        "course_search",
        "SELECT * FROM src.course_search WHERE course_id IN (SELECT course_id FROM courses)",
    ),
    (
        "subject_search",
        "SELECT * FROM src.subject_search WHERE subject_code IN (SELECT subject_code FROM subjects)",
    ),
    (
        "instructor_search",
        "SELECT * FROM src.instructor_search "
        "WHERE instructor_id IN (SELECT instructor_id FROM instructors)",
    ),
]

# course-db's MaterializedViews, which derive the page views from the
# canonical tables, in order: later ones read earlier ones.
GRADES = ["a", "ab", "b", "bc", "c", "d", "f", "s", "u", "cr", "n", "p", "i", "nw", "nr", "other"]
COUNTS = [f"{x}_count" for x in GRADES] + ["grade_reports"]
SUMS = ", ".join([f"coalesce(sum(g.{x}_count), 0)" for x in GRADES] + ["count(g.a_count)"])
VIEW_SUMS = ", ".join(f"sum(t.{x})" for x in COUNTS)
CREDITED_ANY = (
    "SELECT DISTINCT g.rowid AS grade_row, t.instructor_id FROM grades g "
    "JOIN teachings t ON t.term_code = g.term_code AND t.subject_code = g.subject_code "
    "AND t.course_number = g.course_number AND t.section = g.section "
    "WHERE t.instructor_id IS NOT NULL"
)
CREDITED = f"{CREDITED_ANY} AND g.course_offering_id IS NOT NULL"
TAUGHT_TERMS = (
    "SELECT DISTINCT instructor_id, term_code FROM teachings WHERE instructor_id IS NOT NULL"
)
TAUGHT_COURSES = (
    "SELECT DISTINCT t.instructor_id, co.course_id, t.term_code FROM teachings t "
    "JOIN offerings o USING (term_code, subject_code, course_number, offer) "
    "JOIN course_offerings co USING (course_offering_id) WHERE t.instructor_id IS NOT NULL"
)
NAMED_SUMS = ", ".join(
    [f"coalesce(sum(g.{x}_count), 0) AS {x}_count" for x in GRADES]
    + ["count(g.a_count) AS grade_reports"]
)
MATERIALIZED_VIEWS = {
    "mv_course_terms": f"SELECT co.course_id, co.term_code, {SUMS} "
    "FROM course_offerings co LEFT JOIN grades g USING (course_offering_id) "
    "GROUP BY co.course_id, co.term_code",
    "mv_course": "SELECT c.course_id, "
    + ", ".join(f"coalesce(sum(t.{x}), 0)" for x in COUNTS)
    + " FROM courses c LEFT JOIN mv_course_terms t USING (course_id) GROUP BY c.course_id",
    "mv_course_instructor_terms": f"SELECT co.course_id, c.instructor_id, co.term_code, {SUMS} "
    f"FROM ({CREDITED}) c JOIN grades g ON g.rowid = c.grade_row "
    "JOIN course_offerings co USING (course_offering_id) "
    "GROUP BY co.course_id, c.instructor_id, co.term_code",
    "mv_course_instructors": "SELECT t.course_id, t.instructor_id, coalesce(i.name, ''), "
    f"{VIEW_SUMS}, min(t.term_code), max(t.term_code) FROM mv_course_instructor_terms t "
    "JOIN instructors i USING (instructor_id) GROUP BY t.course_id, t.instructor_id",
    "mv_instructor_terms": "SELECT k.instructor_id, k.term_code, "
    + ", ".join(f"coalesce(s.{x}, 0)" for x in COUNTS)
    + f" FROM ({TAUGHT_TERMS}) k LEFT JOIN (SELECT c.instructor_id, g.term_code, {NAMED_SUMS} "
    f"FROM ({CREDITED_ANY}) c JOIN grades g ON g.rowid = c.grade_row GROUP BY 1, 2) s "
    "USING (instructor_id, term_code)",
    "mv_instructor_courses": "SELECT k.instructor_id, k.course_id, "
    + ", ".join(f"coalesce(s.{x}, 0)" for x in COUNTS)
    + ", k.first_term_code, k.last_term_code FROM (SELECT instructor_id, course_id, "
    "min(term_code) AS first_term_code, max(term_code) AS last_term_code FROM ("
    f"{TAUGHT_COURSES} UNION SELECT c.instructor_id, co.course_id, g.term_code "
    f"FROM ({CREDITED}) c JOIN grades g ON g.rowid = c.grade_row "
    "JOIN course_offerings co USING (course_offering_id)) GROUP BY 1, 2) k "
    f"LEFT JOIN (SELECT c.instructor_id, co.course_id, {NAMED_SUMS} FROM ({CREDITED}) c "
    "JOIN grades g ON g.rowid = c.grade_row JOIN course_offerings co "
    "USING (course_offering_id) GROUP BY 1, 2) s USING (instructor_id, course_id)",
    "mv_instructor": "SELECT i.instructor_id, "
    + ", ".join(f"coalesce(sum(t.{x}), 0)" for x in COUNTS)
    + ", min(t.term_code), max(t.term_code) FROM instructors i "
    "LEFT JOIN mv_instructor_terms t USING (instructor_id) GROUP BY i.instructor_id",
    "mv_subject_terms": f"SELECT g.subject_code, g.term_code, {SUMS} FROM grades g "
    "GROUP BY g.subject_code, g.term_code",
    "mv_subject": "SELECT s.subject_code, "
    + ", ".join(f"coalesce(sum(t.{x}), 0)" for x in COUNTS)
    + ", min(t.term_code), max(t.term_code) FROM subjects s "
    "LEFT JOIN mv_subject_terms t USING (subject_code) GROUP BY s.subject_code",
    "mv_subject_courses": "SELECT m.subject_code, m.course_id, coalesce(cg.graded, 0), "
    "coalesce(cg.grade_reports, 0), cg.gpa FROM (SELECT DISTINCT o.subject_code, co.course_id "
    "FROM offerings o JOIN course_offerings co USING (course_offering_id)) m "
    "LEFT JOIN course_grades cg USING (course_id)",
}


# course-db's CourseListings: each course's latest term's listings, the one
# most students took that term first, then most in every term, then by
# abbreviation, recomputed so they agree with the slice's terms.
STUDENTS = " + ".join(f"coalesce({x}_count, 0)" for x in GRADES)
COURSE_LISTINGS = (
    "WITH latest AS (SELECT course_id, max(term_code) AS term_code FROM course_offerings "
    "GROUP BY course_id), "
    "listings AS (SELECT DISTINCT co.course_id, o.subject_code FROM latest l "
    "JOIN course_offerings co ON co.course_id = l.course_id AND co.term_code = l.term_code "
    "JOIN offerings o ON o.course_offering_id = co.course_offering_id), "
    "students AS (SELECT co.course_id, g.subject_code, "
    "sum(CASE WHEN co.term_code = l.term_code THEN g.n END) AS latest, sum(g.n) AS total "
    f"FROM (SELECT course_offering_id, subject_code, {STUDENTS} AS n FROM grades "
    "WHERE course_offering_id IS NOT NULL) g "
    "JOIN course_offerings co USING (course_offering_id) JOIN latest l USING (course_id) "
    "GROUP BY co.course_id, g.subject_code) "
    "SELECT li.course_id, row_number() OVER (PARTITION BY li.course_id "
    "ORDER BY coalesce(st.latest, 0) DESC, coalesce(st.total, 0) DESC, "
    "coalesce(s.abbreviation, li.subject_code), li.subject_code) - 1, li.subject_code "
    "FROM listings li LEFT JOIN (SELECT DISTINCT subject_code, abbreviation FROM subjects) s "
    "USING (subject_code) LEFT JOIN students st USING (course_id, subject_code)"
)


def literal(value):
    if value is None:
        return "NULL"
    if isinstance(value, (int, float)):
        return repr(value)
    return "'" + value.replace("'", "''") + "'"


def main(release, tag):
    db = sqlite3.connect(":memory:")
    db.execute("ATTACH DATABASE ? AS src", (f"file:{release}?mode=ro",))
    rows = db.execute(
        "SELECT type, name, sql FROM src.sqlite_master WHERE sql IS NOT NULL "
        "ORDER BY type = 'index', rowid"
    ).fetchall()
    # FTS5 tables' shadow tables come with them.
    fts = [name for _, name, sql in rows if "USING fts5" in sql]
    schema = [row for row in rows if not any(row[1].startswith(f"{t}_") for t in fts)]
    tables = [sql for kind, _, sql in schema if kind == "table"]
    indexes = [sql for kind, _, sql in schema if kind == "index"]
    unique = [sql for sql in indexes if sql.startswith("CREATE UNIQUE INDEX")]
    indexes = [sql for sql in indexes if sql not in unique]
    for sql in tables:
        db.execute(sql)

    terms = ", ".join(str(t) for t in TERMS)
    listings = ", ".join(f"({literal(s)}, {literal(n)})" for s, n in LISTINGS)
    for table, select in ROWS:
        db.execute(f"INSERT INTO {table} {select.format(terms=terms, listings=listings)}")
    for table, key, resources, totals in AGGREGATES:
        db.execute(
            f"INSERT INTO {table} SELECT r.{key}, coalesce(t.graded, 0), "
            f"coalesce(t.grade_reports, 0), t.gpa FROM {resources} r "
            f"LEFT JOIN ({totals}) t USING ({key})"
        )
    db.execute(f"INSERT INTO course_listings {COURSE_LISTINGS}")
    db.execute("INSERT INTO mv_schema SELECT version FROM src.mv_schema")
    for table, select in MATERIALIZED_VIEWS.items():
        db.execute(f"INSERT INTO {table} {select}")

    names = [name for kind, name, _ in schema if kind == "table"]
    with OUT.open("w") as out:
        out.write(
            f"-- A slice of course-db's release {tag}, written by make-course-db.py.\n"
        )
        for sql in tables:
            out.write(f"{sql};\n")
        # Unique keys go first: the views' foreign keys need them as rows go in.
        for sql in unique:
            out.write(f"{sql};\n")
        for name in names:
            columns = [row[1] for row in db.execute(f"PRAGMA table_info({name})")]
            keys = ", ".join(str(i + 1) for i in range(len(columns)))
            for row in db.execute(f"SELECT * FROM {name} ORDER BY {keys}"):
                out.write(f"INSERT INTO {name} VALUES({','.join(map(literal, row))});\n")
        for sql in indexes:
            out.write(f"{sql};\n")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(f"usage: {sys.argv[0]} <course-db.sqlite> <release tag>")
    main(sys.argv[1], sys.argv[2])
