//! `subjects/{subject}`: a subject by its code, such as `subjects/266`.

use rusqlite::{Connection, Row};

use super::{
    GradeTotals,
    list::{FilterField, ListRequest, Op, Page, Plan, text},
    row,
};
use crate::data::{Error, Result};

/// A subject, such as Computer Sciences.
#[derive(Clone, Debug, PartialEq)]
pub struct Subject {
    /// The subject's code, such as `266`.
    pub code: String,
    /// The subject's name, such as `COMPUTER SCIENCES`.
    pub display_name: String,
    /// The subject's abbreviation, such as `COMP SCI`.
    pub abbreviation: String,
    /// The totals of the subject's grades.
    pub grades: GradeTotals,
}

const SELECT: &str = "SELECT s.subject_code, coalesce(s.name, ''), coalesce(s.abbreviation, ''), \
    coalesce(g.graded, 0), coalesce(g.grade_reports, 0), g.gpa \
    FROM subjects s LEFT JOIN subject_grades g USING (subject_code)";

const ORDER: &[(&str, &str)] = &[
    ("name", "s.subject_code"),
    ("gpa", "g.gpa"),
    ("graded", "coalesce(g.graded, 0)"),
];

const FILTERS: &[FilterField] = &[FilterField {
    name: "abbreviation",
    op: Op::Equals,
    condition: "s.abbreviation = ?",
    parse: text,
}];

fn subject(row: &Row<'_>) -> rusqlite::Result<Subject> {
    Ok(Subject {
        code: row.get(0)?,
        display_name: row.get(1)?,
        abbreviation: row.get(2)?,
        grades: GradeTotals::from_row(row, 3)?,
    })
}

/// Gets the subject with `code`.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such subject.
pub fn get(conn: &Connection, code: &str) -> Result<Subject> {
    row(
        conn,
        &format!("{SELECT} WHERE s.subject_code = ?1"),
        [code],
        subject,
    )?
    .ok_or_else(|| Error::NotFound(format!("subjects/{code} doesn't exist.")))
}

/// Lists subjects, by code unless `request` sorts them by `name` (their
/// code), `gpa` or `graded`. They can be filtered by `abbreviation`.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid.
pub fn list(conn: &Connection, request: &ListRequest) -> Result<Page<Subject>> {
    Plan::new(request, ORDER, FILTERS, "", "s.subject_code")?.page(conn, SELECT, subject)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::testing::database;

    #[test]
    fn gets_a_subject() {
        let db = database();
        let subject = db.read_blocking(|r| get(r, "266")).unwrap();
        assert_eq!(subject.abbreviation, "COMP SCI");
        assert_eq!(subject.display_name, "COMPUTER SCIENCES");
        assert_eq!(subject.grades.graded, 4948);
        assert_eq!(subject.grades.grade_reports, 28);
        assert!(subject.grades.gpa.is_some());
    }

    #[test]
    fn doesnt_get_a_missing_subject() {
        let db = database();
        let error = db.read_blocking(|r| get(r, "999")).unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m == "subjects/999 doesn't exist."));
    }

    #[test]
    fn lists_subjects() {
        let db = database();
        let page = db
            .read_blocking(|r| list(r, &ListRequest::default()))
            .unwrap();
        let codes: Vec<_> = page.items.iter().map(|s| s.code.as_str()).collect();
        assert_eq!(codes, ["235", "236", "266", "320", "448", "600", "912"]);
        assert_eq!(page.next_page_token, None);
        assert_eq!(page.total_size, Some(7));

        let request = ListRequest {
            order_by: "graded desc".into(),
            page_size: 1,
            ..ListRequest::default()
        };
        let page = db.read_blocking(|r| list(r, &request)).unwrap();
        assert_eq!(page.items[0].abbreviation, "MATH");
        assert_eq!(page.next_page_token.as_deref(), Some("1"));

        let request = ListRequest {
            filter: r#"abbreviation = "E C E""#.into(),
            ..ListRequest::default()
        };
        let page = db.read_blocking(|r| list(r, &request)).unwrap();
        assert_eq!(page.items[0].code, "320");
        assert_eq!(page.total_size, Some(1));
    }
}
