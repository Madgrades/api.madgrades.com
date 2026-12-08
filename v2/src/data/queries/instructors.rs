//! `instructors/{instructor}`: an instructor by their ID.

use rusqlite::{Connection, Row};

use super::{
    GradeTotals,
    list::{FilterField, ListRequest, Op, Page, Plan, text},
    row,
};
use crate::data::{Error, Result};

/// An instructor.
#[derive(Clone, Debug, PartialEq)]
pub struct Instructor {
    /// The instructor's ID, their employee ID.
    pub id: String,
    /// The instructor's name.
    pub display_name: String,
    /// The totals of the grades of the sections they taught.
    pub grades: GradeTotals,
}

const SELECT: &str = "SELECT i.instructor_id, coalesce(i.name, ''), \
    coalesce(g.graded, 0), coalesce(g.grade_reports, 0), g.gpa \
    FROM instructors i LEFT JOIN instructor_grades g USING (instructor_id)";

const ORDER: &[(&str, &str)] = &[
    ("name", "i.instructor_id"),
    ("gpa", "g.gpa"),
    ("graded", "coalesce(g.graded, 0)"),
];

const FILTERS: &[FilterField] = &[FilterField {
    name: "display_name",
    op: Op::Equals,
    condition: "i.name = ?",
    parse: text,
}];

fn instructor(row: &Row<'_>) -> rusqlite::Result<Instructor> {
    Ok(Instructor {
        id: row.get(0)?,
        display_name: row.get(1)?,
        grades: GradeTotals::from_row(row, 2)?,
    })
}

/// Gets the instructor with `id`.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such instructor.
pub fn get(conn: &Connection, id: &str) -> Result<Instructor> {
    row(
        conn,
        &format!("{SELECT} WHERE i.instructor_id = ?1"),
        [id],
        instructor,
    )?
    .ok_or_else(|| Error::NotFound(format!("instructors/{id} doesn't exist.")))
}

/// Gets the instructors with `ids`, in their order.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if any of them doesn't exist.
pub fn batch_get(conn: &Connection, ids: &[impl AsRef<str>]) -> Result<Vec<Instructor>> {
    ids.iter().map(|id| get(conn, id.as_ref())).collect()
}

/// Lists instructors, by ID unless `request` sorts them by `name` (their ID),
/// `gpa` or `graded`. They can be filtered by `display_name`.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid.
pub fn list(conn: &Connection, request: &ListRequest) -> Result<Page<Instructor>> {
    Plan::new(request, ORDER, FILTERS, "", "i.instructor_id")?.page(conn, SELECT, instructor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::testing::database;

    #[test]
    fn gets_an_instructor() {
        let db = database();
        let instructor = db.read_blocking(|r| get(r, "0003467904")).unwrap();
        assert_eq!(instructor.grades.graded, 853);
        assert_ne!(instructor.display_name.len(), 0);
        let error = db.read_blocking(|r| get(r, "0")).unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m == "instructors/0 doesn't exist."));
    }

    #[test]
    fn gets_instructors_in_a_batch() {
        let db = database();
        let ids = ["0005886956", "0003467904"];
        let instructors = db.read_blocking(|r| batch_get(r, &ids)).unwrap();
        let got: Vec<_> = instructors.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(got, ids);
        let error = db
            .read_blocking(|r| batch_get(r, &["0003467904", "0"]))
            .unwrap_err();
        assert!(matches!(error, Error::NotFound(_)));
    }

    #[test]
    fn lists_instructors() {
        let db = database();
        let request = ListRequest {
            order_by: "graded desc".into(),
            page_size: 2,
            ..ListRequest::default()
        };
        let page = db.read_blocking(|r| list(r, &request)).unwrap();
        assert_eq!(page.items[0].id, "0003467904");
        assert!(page.items[0].grades.graded >= page.items[1].grades.graded);
        assert_eq!(page.total_size, Some(222));

        let name = page.items[0].display_name.clone();
        let request = ListRequest {
            filter: format!("display_name = {name:?}"),
            ..ListRequest::default()
        };
        let page = db.read_blocking(|r| list(r, &request)).unwrap();
        assert_eq!(page.items[0].id, "0003467904");
    }
}
