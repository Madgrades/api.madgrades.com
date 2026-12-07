//! `terms/{term}`: a term by its code, such as `terms/1252`.

use rusqlite::Connection;

use super::{
    list::{ListRequest, Page, Plan},
    row,
};
use crate::data::{Error, Result};

/// A term that has offerings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Term {
    /// The term's code, such as `1252`.
    pub code: i64,
    /// The term's name, such as `Fall 2024`.
    pub name: String,
}

impl Term {
    /// The term with `code`, named by UW's term codes: the code without its
    /// last digit is the academic year's end, counting from 1900, and its last
    /// digit is the season, 2 for fall, 4 for spring and 6 for summer.
    #[must_use]
    pub fn new(code: i64) -> Self {
        let year = 1900 + code / 10;
        let name = match code % 10 {
            2 => format!("Fall {}", year - 1),
            4 => format!("Spring {year}"),
            6 => format!("Summer {year}"),
            _ => code.to_string(),
        };
        Self { code, name }
    }
}

const ORDER: &[(&str, &str)] = &[("code", "term_code")];

/// Gets the term with `code`.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if no offering is in such a term.
pub fn get(conn: &Connection, code: &str) -> Result<Term> {
    let not_found = || Error::NotFound(format!("terms/{code} doesn't exist."));
    let code: i64 = code.parse().map_err(|_| not_found())?;
    row(
        conn,
        "SELECT term_code FROM offerings WHERE term_code = ?1 LIMIT 1",
        [code],
        |row| row.get(0),
    )?
    .map(Term::new)
    .ok_or_else(not_found)
}

/// Lists terms, oldest first unless `request` sorts them by `code desc`.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid.
pub fn list(conn: &Connection, request: &ListRequest) -> Result<Page<Term>> {
    Plan::new(request, ORDER, &[], "", "term_code")?.page(
        conn,
        "SELECT term_code FROM (SELECT DISTINCT term_code FROM offerings)",
        |row| row.get(0).map(Term::new),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::testing::database;

    #[test]
    fn names_terms() {
        assert_eq!(Term::new(1252).name, "Fall 2024");
        assert_eq!(Term::new(1254).name, "Spring 2025");
        assert_eq!(Term::new(1256).name, "Summer 2025");
        assert_eq!(Term::new(1072).name, "Fall 2006");
        assert_eq!(Term::new(1253).name, "1253");
    }

    #[test]
    fn gets_a_term() {
        let db = database();
        assert_eq!(
            db.read_blocking(|r| get(r, "1252")).unwrap(),
            Term::new(1252)
        );
        for missing in ["1262", "fall"] {
            let error = db.read_blocking(|r| get(r, missing)).unwrap_err();
            assert!(matches!(error, Error::NotFound(_)), "{missing}");
        }
    }

    #[test]
    fn lists_terms() {
        let db = database();
        let request = ListRequest {
            order_by: "code desc".into(),
            ..ListRequest::default()
        };
        let page = db.read_blocking(|r| list(r, &request)).unwrap();
        assert_eq!(page.items, [Term::new(1252), Term::new(1244)]);
    }
}
