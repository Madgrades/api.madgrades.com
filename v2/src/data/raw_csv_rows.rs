//! Where each row of a release's raw CSVs starts, held in memory once per
//! release, so a citation's range of raw lines can end on the last line of
//! its last row rather than the line that row starts on.
//!
//! A row can span more than one line: a grade report row whose course name
//! wraps, or a section, whose first DIR line is followed by one per other
//! instructor, any of which may wrap. Each row ends on the line before the
//! next row in its file starts. course-db has a `grades` row for every raw
//! grade report row and a `sections` row for every section's first DIR line,
//! but finding the next one by query reads every row of the term, on every
//! page.

use std::collections::HashMap;

use super::{Database, Result};

/// A raw CSV of a term.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawCsv {
    /// The grade report, `raw/<term>-PDGR.csv`.
    Grades,
    /// The DIR, `raw/<term>-DIR.csv`.
    Dir,
}

/// The lines each term's raw CSV rows start on.
#[derive(Debug, Default)]
pub struct RawCsvRows {
    /// Each term's grade report rows' first lines, sorted.
    grades: HashMap<i64, Vec<i64>>,
    /// Each term's sections' first DIR lines, sorted.
    dir: HashMap<i64, Vec<i64>>,
}

impl RawCsvRows {
    /// Reads where `db`'s rows start; a release without the lines has none.
    pub(super) async fn load(db: &Database) -> Result<Self> {
        // Runtime queries, as the fixture's tables have no line columns.
        let (grades, dir) = tokio::try_join!(starts(db, "grades"), starts(db, "sections"),)?;
        Ok(Self { grades, dir })
    }

    /// The last line of a range in `term`'s `csv` whose last row starts on
    /// `line`: the line before the next row starts, or `line` itself when
    /// no row follows it.
    #[must_use]
    pub fn last_line(&self, csv: RawCsv, term: i64, line: i64) -> i64 {
        let terms = match csv {
            RawCsv::Grades => &self.grades,
            RawCsv::Dir => &self.dir,
        };
        terms
            .get(&term)
            .and_then(|starts| starts.get(starts.partition_point(|&start| start <= line)))
            .map_or(line, |next| next - 1)
    }
}

/// The sorted `raw_csv_line`s of `table`'s rows in each term, or none when
/// it has no such column.
async fn starts(db: &Database, table: &str) -> Result<HashMap<i64, Vec<i64>>> {
    let mut terms = HashMap::new();
    let has_lines: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = 'raw_csv_line')",
    )
    .bind(table)
    .fetch_one(db.pool())
    .await?;
    if !has_lines {
        return Ok(terms);
    }
    // `table` is one of the two names above, not input. A term at a time:
    // a whole table is over a million rows, which a slow server can't read
    // within one statement's deadline.
    let codes: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT DISTINCT term_code FROM {table} WHERE term_code IS NOT NULL"
    )))
    .fetch_all(db.pool())
    .await?;
    let sql = format!(
        "SELECT raw_csv_line FROM {table} \
         WHERE term_code = ?1 AND raw_csv_line IS NOT NULL ORDER BY raw_csv_line"
    );
    for code in codes {
        let starts: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone()))
            .bind(code)
            .fetch_all(db.pool())
            .await?;
        terms.insert(code, starts);
    }
    Ok(terms)
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;

    fn rows() -> RawCsvRows {
        RawCsvRows {
            // Line 12's row wraps onto line 13.
            grades: HashMap::from([(1104, vec![10, 11, 12, 14])]),
            // Line 20's section has DIR lines 20 to 22.
            dir: HashMap::from([(1244, vec![20, 23])]),
        }
    }

    #[gtest]
    fn ends_a_range_on_the_line_before_the_next_row() {
        let rows = rows();
        expect_that!(rows.last_line(RawCsv::Grades, 1104, 11), eq(11));
        expect_that!(rows.last_line(RawCsv::Grades, 1104, 12), eq(13));
        expect_that!(rows.last_line(RawCsv::Dir, 1244, 20), eq(22));
    }

    #[gtest]
    fn keeps_the_line_when_no_row_follows() {
        let rows = rows();
        expect_that!(rows.last_line(RawCsv::Grades, 1104, 14), eq(14));
        expect_that!(rows.last_line(RawCsv::Dir, 1244, 23), eq(23));
        expect_that!(rows.last_line(RawCsv::Grades, 1252, 30), eq(30));
        expect_that!(rows.last_line(RawCsv::Dir, 1104, 12), eq(12));
    }
}
