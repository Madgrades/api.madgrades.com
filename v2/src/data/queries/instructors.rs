//! `instructors/{instructor}`: an instructor by their ID.

use rusqlite::{Connection, Row, types::Value};

use super::{
    GradeTotals,
    list::{FilterField, ListRequest, Page, Plan, resource_id},
    row,
};
use crate::data::{Error, Result};

/// An instructor.
#[derive(Clone, Debug, PartialEq)]
pub struct Instructor {
    /// The instructor's ID, their employee ID.
    pub id: String,
    /// The instructor's name.
    pub name: String,
    /// The totals of the grades of the sections they taught.
    pub grades: GradeTotals,
}

const SELECT: &str = "SELECT i.instructor_id, coalesce(i.name, ''), \
    coalesce(g.graded, 0), coalesce(g.grade_reports, 0), g.gpa \
    FROM instructors i LEFT JOIN instructor_grades g USING (instructor_id)";

const ORDER: &[(&str, &str)] = &[
    ("id", "i.instructor_id"),
    ("name", "i.name"),
    ("graded", "coalesce(g.graded, 0)"),
    ("gpa", "g.gpa"),
];

const FILTERS: &[FilterField] = &[FilterField {
    name: "subject",
    condition: "EXISTS (SELECT 1 FROM teachings t \
        WHERE t.instructor_id = i.instructor_id AND t.subject_code = ?)",
    parse: |value| resource_id("subjects", value).map(Value::Text),
}];

fn instructor(row: &Row<'_>) -> rusqlite::Result<Instructor> {
    Ok(Instructor {
        id: row.get(0)?,
        name: row.get(1)?,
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

/// Lists instructors, by ID unless `request` sorts them otherwise. They can be
/// sorted by `id`, `name`, `graded` and `gpa`, and filtered by a `subject`
/// they taught, such as `subject = "subjects/266"`.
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
        assert_ne!(instructor.name.len(), 0);
        let error = db.read_blocking(|r| get(r, "0")).unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m == "instructors/0 doesn't exist."));
    }

    #[test]
    fn lists_instructors() {
        let db = database();
        let request = ListRequest {
            order_by: "graded desc".into(),
            filter: r#"subject = "subjects/600""#.into(),
            page_size: 2,
            ..ListRequest::default()
        };
        let page = db.read_blocking(|r| list(r, &request)).unwrap();
        assert_eq!(page.items.len(), 2);
        assert!(page.items[0].grades.graded >= page.items[1].grades.graded);
        assert!(page.next_page_token.is_some());

        let all = db
            .read_blocking(|r| list(r, &ListRequest::default()))
            .unwrap();
        assert_eq!(all.items.len(), 50);
        assert!(all.items.is_sorted_by(|a, b| a.id < b.id));
    }
}
