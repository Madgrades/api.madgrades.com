//! `subjects/{subject}`: a subject by its code, such as `subjects/266`.

use sqlx::FromRow;

use super::{
    GradeTotals,
    list::{FilterField, ListRequest, Op, Page, Plan, text},
};
use crate::data::{Database, Error, Result};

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

/// A row of [`SELECT`].
#[derive(FromRow)]
struct Row {
    code: String,
    display_name: String,
    abbreviation: String,
    graded: i64,
    grade_reports: i64,
    gpa: Option<f64>,
}

impl From<Row> for Subject {
    fn from(row: Row) -> Self {
        Self {
            code: row.code,
            display_name: row.display_name,
            abbreviation: row.abbreviation,
            grades: GradeTotals {
                graded: row.graded,
                grade_reports: row.grade_reports,
                gpa: row.gpa,
            },
        }
    }
}

const SELECT: &str = "SELECT s.subject_code AS code, coalesce(s.name, '') AS display_name, \
    coalesce(s.abbreviation, '') AS abbreviation, coalesce(g.graded, 0) AS graded, \
    coalesce(g.grade_reports, 0) AS grade_reports, g.gpa AS gpa \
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

/// Gets the subject with `code`.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such subject.
pub async fn get(db: &Database, code: &str) -> Result<Subject> {
    // [`SELECT`] with the macros' type overrides.
    let row = sqlx::query_as!(
        Row,
        r#"SELECT s.subject_code AS "code!", coalesce(s.name, '') AS "display_name!: String",
               coalesce(s.abbreviation, '') AS "abbreviation!: String",
               coalesce(g.graded, 0) AS "graded!: i64",
               coalesce(g.grade_reports, 0) AS "grade_reports!: i64", g.gpa AS "gpa?: f64"
           FROM subjects s LEFT JOIN subject_grades g USING (subject_code)
           WHERE s.subject_code = ?1"#,
        code
    )
    .fetch_optional(db.pool())
    .await?;
    row.map(Subject::from)
        .ok_or_else(|| Error::NotFound(format!("subjects/{code} doesn't exist.")))
}

/// Lists subjects, by code unless `request` sorts them by `name` (their
/// code), `gpa` or `graded`. They can be filtered by `abbreviation`.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid.
pub async fn list(db: &Database, request: &ListRequest) -> Result<Page<Subject>> {
    let page = Plan::new(request, ORDER, FILTERS, "", "s.subject_code")?
        .page::<Row>(db, SELECT)
        .await?;
    Ok(page.map(Subject::from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::testing::database;

    #[tokio::test]
    async fn gets_a_subject() {
        let db = database().await;
        let subject = get(&db, "266").await.unwrap();
        assert_eq!(subject.abbreviation, "COMP SCI");
        assert_eq!(subject.display_name, "COMPUTER SCIENCES");
        assert_eq!(subject.grades.graded, 4948);
        assert_eq!(subject.grades.grade_reports, 28);
        assert!(subject.grades.gpa.is_some());
    }

    #[tokio::test]
    async fn doesnt_get_a_missing_subject() {
        let db = database().await;
        let error = get(&db, "999").await.unwrap_err();
        assert!(matches!(error, Error::NotFound(m) if m == "subjects/999 doesn't exist."));
    }

    #[tokio::test]
    async fn lists_subjects() {
        let db = database().await;
        let page = list(&db, &ListRequest::default()).await.unwrap();
        let codes: Vec<_> = page.items.iter().map(|s| s.code.as_str()).collect();
        assert_eq!(codes, ["235", "236", "266", "320", "448", "600", "912"]);
        assert_eq!(page.next_page_token, None);
        assert_eq!(page.total_size, Some(7));

        let request = ListRequest {
            order_by: "graded desc".into(),
            page_size: 1,
            ..ListRequest::default()
        };
        let page = list(&db, &request).await.unwrap();
        assert_eq!(page.items[0].abbreviation, "MATH");
        assert_eq!(page.next_page_token.as_deref(), Some("1"));

        let request = ListRequest {
            filter: r#"abbreviation = "E C E""#.into(),
            ..ListRequest::default()
        };
        let page = list(&db, &request).await.unwrap();
        assert_eq!(page.items[0].code, "320");
        assert_eq!(page.total_size, Some(1));
    }
}
