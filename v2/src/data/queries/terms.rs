//! `terms/{term}`: a term by its code, such as `terms/1252`.
//!
//! A term's code names it: without its last digit, it's the year its academic
//! year ends in, counting from 1900, and its last digit is the season, 2 for
//! fall, 4 for spring and 6 for summer. 1252 is Fall 2024.

use sqlx::FromRow;

use super::list::{FilterField, ListRequest, Op, Page, Plan, Value};
use crate::data::{Database, Error, Result};

/// A season in which a term runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Season {
    /// The fall semester.
    Fall,
    /// The spring semester.
    Spring,
    /// The summer sessions.
    Summer,
}

/// A term that has offerings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Term {
    /// The term's code, such as `1252`.
    pub code: i64,
    /// The term's name, such as `Fall 2024`.
    pub display_name: String,
    /// The term's season, or `None` for a code whose last digit isn't one.
    pub season: Option<Season>,
    /// The calendar year the term starts in, such as `2024`.
    pub year: i64,
}

impl Term {
    /// The term with `code`.
    #[must_use]
    pub fn new(code: i64) -> Self {
        let year = 1900 + code / 10;
        let (season, year, display_name) = match code % 10 {
            2 => (Some(Season::Fall), year - 1, format!("Fall {}", year - 1)),
            4 => (Some(Season::Spring), year, format!("Spring {year}")),
            6 => (Some(Season::Summer), year, format!("Summer {year}")),
            _ => (None, year, code.to_string()),
        };
        Self {
            code,
            display_name,
            season,
            year,
        }
    }
}

const ORDER: &[(&str, &str)] = &[("name", "term_code")];

/// [`Term::new`]'s season and year in SQL.
const FILTERS: &[FilterField] = &[
    FilterField {
        name: "season",
        op: Op::Equals,
        condition: "term_code % 10 = ?",
        parse: |value| {
            let digit = match value {
                "SEASON_FALL" => 2,
                "SEASON_SPRING" => 4,
                "SEASON_SUMMER" => 6,
                _ => return None,
            };
            Some(Value::Integer(digit))
        },
    },
    FilterField {
        name: "year",
        op: Op::Equals,
        condition: "1900 + term_code / 10 - (term_code % 10 = 2) = ?",
        parse: |value| value.parse().ok().map(Value::Integer),
    },
];

/// Gets the term with `code`.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if no offering is in such a term.
pub async fn get(db: &Database, code: &str) -> Result<Term> {
    let not_found = || Error::NotFound(format!("terms/{code} doesn't exist."));
    let code: i64 = code.parse().map_err(|_| not_found())?;
    let found = sqlx::query_scalar!(
        r#"SELECT term_code AS "term_code!" FROM offerings WHERE term_code = ?1 LIMIT 1"#,
        code
    )
    .fetch_optional(db.pool())
    .await?;
    found.map(Term::new).ok_or_else(not_found)
}

/// A row of a list of terms.
#[derive(FromRow)]
struct Row {
    term_code: i64,
}

/// Lists terms, newest first unless `request` sorts them by `name`, their
/// code. They can be filtered by `season`, such as `SEASON_FALL`, and `year`.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid.
pub async fn list(db: &Database, request: &ListRequest) -> Result<Page<Term>> {
    let page = Plan::new(request, ORDER, FILTERS, "name desc", "term_code")?
        .page::<Row>(
            db,
            "SELECT term_code FROM (SELECT DISTINCT term_code FROM offerings)",
        )
        .await?;
    Ok(page.map(|row| Term::new(row.term_code)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::testing::database;

    #[test]
    fn names_terms() {
        let fall = Term::new(1252);
        assert_eq!(
            (fall.display_name.as_str(), fall.season, fall.year),
            ("Fall 2024", Some(Season::Fall), 2024)
        );
        let spring = Term::new(1254);
        assert_eq!(
            (spring.display_name.as_str(), spring.season, spring.year),
            ("Spring 2025", Some(Season::Spring), 2025)
        );
        assert_eq!(Term::new(1256).display_name, "Summer 2025");
        assert_eq!(Term::new(1072).display_name, "Fall 2006");
        assert_eq!(Term::new(1253).season, None);
        assert_eq!(Term::new(1253).display_name, "1253");
    }

    #[tokio::test]
    async fn gets_a_term() {
        let db = database().await;
        assert_eq!(get(&db, "1252").await.unwrap(), Term::new(1252));
        for missing in ["1262", "fall"] {
            let error = get(&db, missing).await.unwrap_err();
            assert!(matches!(error, Error::NotFound(_)), "{missing}");
        }
    }

    async fn codes(request: &ListRequest) -> Vec<i64> {
        let db = database().await;
        let page = list(&db, request).await.unwrap();
        page.items.into_iter().map(|t| t.code).collect()
    }

    #[tokio::test]
    async fn lists_terms() {
        assert_eq!(codes(&ListRequest::default()).await, [1252, 1244]);
        let oldest_first = ListRequest {
            order_by: "name".into(),
            ..ListRequest::default()
        };
        assert_eq!(codes(&oldest_first).await, [1244, 1252]);
        let fall = ListRequest {
            filter: "season = SEASON_FALL AND year = 2024".into(),
            ..ListRequest::default()
        };
        assert_eq!(codes(&fall).await, [1252]);
        let spring = ListRequest {
            filter: "year = 2024".into(),
            ..ListRequest::default()
        };
        assert_eq!(codes(&spring).await, [1252, 1244]);
        let bad = ListRequest {
            filter: "season = WINTER".into(),
            ..ListRequest::default()
        };
        let db = database().await;
        assert!(list(&db, &bad).await.is_err());
    }
}
