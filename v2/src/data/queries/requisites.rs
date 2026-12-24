//! `courses/{course}/requisites`: a course's requisites as the newest course
//! catalog prints them, from course-db's `current_course_requisite`.

use std::collections::HashMap;

use serde_json::Value;

use super::{
    catalog::{self, CatalogSource, ListedCourse, SourceRow},
    ids_json,
};
use crate::data::{Database, Error, Result};

/// How much of the requisites' text course-db read into a tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    /// All of it.
    Full,
    /// Some of it, with `unparsed` nodes for the rest.
    Partial,
    /// None of it: the tree is one `unparsed` node.
    Unparsed,
    /// There are no requisites, only exclusions if anything.
    None,
}

impl Coverage {
    /// The coverage of course-db's `status`, `None` meaning the catalog
    /// prints no requisites; `None` for a status it doesn't have.
    pub(in crate::data) fn parse(status: Option<&str>) -> Option<Self> {
        match status {
            Some("full") => Some(Self::Full),
            Some("partial") => Some(Self::Partial),
            Some("unparsed") => Some(Self::Unparsed),
            Some("none") | None => Some(Self::None),
            Some(_) => None,
        }
    }
}

/// A course's current requisites.
#[derive(Clone, Debug, PartialEq)]
pub enum Requisites {
    /// The newest catalog prints the course.
    InCatalog(Box<CatalogRequisites>),
    /// The newest catalog doesn't print the course.
    NotInCatalog,
}

/// A course's requisites as the newest catalog prints them.
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogRequisites {
    /// The text, or empty if there's none.
    pub text: String,
    /// How much of it is in `tree`.
    pub coverage: Coverage,
    /// The tree course-db read from the text, if any.
    pub tree: Option<Value>,
    /// Listings whose credit keeps a student out of the course.
    pub exclusions: Vec<String>,
    /// Each listing in `tree` and `exclusions`, once, in order, with the ID
    /// of the course it names, if any.
    pub courses: Vec<(String, Option<ListedCourse>)>,
    /// Where the catalog printed them.
    pub source: CatalogSource,
    /// The edition since which the tree has been the same, if there are
    /// requisites.
    pub since_edition: Option<String>,
}

/// The requisites of the course with current ID `course`.
///
/// # Errors
///
/// Returns an error if SQLite fails or course-db's row isn't valid.
pub async fn get(db: &Database, course: &str) -> Result<Requisites> {
    let Some(row) = sqlx::query_file!("src/data/queries/requisites/get.sql", course)
        .fetch_optional(db.pool())
        .await?
    else {
        return Ok(Requisites::NotInCatalog);
    };
    let coverage = Coverage::parse(row.status.as_deref())
        .ok_or_else(|| invalid_row(course, &format!("status {:?}", row.status)))?;
    let tree = row
        .tree
        .map(|tree| serde_json::from_str::<Value>(&tree))
        .transpose()
        .map_err(|e| invalid_row(course, &e.to_string()))?;
    let exclusions = exclusions(course, row.exclusions.as_deref())?;
    let mut listings = Vec::new();
    if let Some(tree) = &tree {
        tree_listings(tree, &mut listings);
    }
    for listing in &exclusions {
        if !listings.contains(listing) {
            listings.push(listing.clone());
        }
    }
    let found = catalog::courses(db, listings.iter().map(String::as_str)).await?;
    let courses = listings
        .into_iter()
        .map(|listing| {
            let course = found.get(&listing).cloned();
            (listing, course)
        })
        .collect();
    Ok(Requisites::InCatalog(Box::new(CatalogRequisites {
        text: row.text.unwrap_or_default(),
        coverage,
        tree,
        exclusions,
        courses,
        since_edition: row.since_edition_id,
        source: CatalogSource::from(SourceRow {
            edition_id: row.edition_id,
            edition_key: row.edition_key,
            edition_url: row.edition_url,
            path: row.path,
            archive_commit: row.archive_commit,
            asset_url: row.asset_url,
            page: row.page,
            column: row.column,
        }),
    })))
}

/// The newest Guide edition that printed any course's requisites, with no
/// page, or `None` without requisites.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn edition(db: &Database) -> Result<Option<CatalogSource>> {
    let row = sqlx::query_file!("src/data/queries/requisites/edition.sql")
        .fetch_optional(db.pool())
        .await?;
    Ok(row.map(|row| {
        CatalogSource::from(SourceRow {
            edition_id: row.edition_id,
            edition_key: row.edition_key,
            edition_url: row.edition_url,
            path: row.path,
            archive_commit: row.archive_commit,
            asset_url: row.asset_url,
            page: None,
            column: None,
        })
    }))
}

/// The text of `courses`' requisites, by course ID, for those the newest
/// catalog prints, read at once for all of them.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn texts(
    db: &Database,
    courses: impl IntoIterator<Item = &str>,
) -> Result<HashMap<String, String>> {
    let ids = ids_json(courses);
    let rows = sqlx::query_file!("src/data/queries/requisites/texts.sql", ids)
        .fetch_all(db.pool())
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.course_id, row.text))
        .collect())
}

/// Adds the listings `node` and its descendants name, in order, each once:
/// the `code` of a `course` node and the `targets` of a `placement` one.
pub(super) fn tree_listings(node: &Value, listings: &mut Vec<String>) {
    let mut add = |listing: Option<&str>| {
        if let Some(listing) = listing
            && !listings.iter().any(|l| l == listing)
        {
            listings.push(listing.to_owned());
        }
    };
    match node.get("type").and_then(Value::as_str) {
        Some("course") => add(node.get("code").and_then(Value::as_str)),
        Some("placement") => {
            for target in node
                .get("targets")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                add(target.as_str());
            }
        }
        _ => {}
    }
    for arg in node
        .get("args")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        tree_listings(arg, listings);
    }
}

/// The listings in `json`, a `course`'s `exclusions` column.
pub(super) fn exclusions(course: &str, json: Option<&str>) -> Result<Vec<String>> {
    json.map_or_else(|| Ok(Vec::new()), serde_json::from_str)
        .map_err(|e| invalid_row(course, &e.to_string()))
}

pub(super) fn invalid_row(course: &str, what: &str) -> Error {
    Error::Sqlite(sqlx::Error::Decode(
        format!("course-db's requisites of {course} have an invalid {what}").into(),
    ))
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;
    use crate::data::testing::database;

    const CS_300: &str = "07eabcce-fdab-3781-99ca-7dc2dc3544ae";
    const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";

    #[gtest]
    #[tokio::test]
    async fn gets_a_course_s_requisites_with_their_courses_and_source() {
        let db = database().await;
        let Requisites::InCatalog(requisites) = get(&db, CS_300).await.unwrap() else {
            panic!("COMP SCI 300 is in the catalog");
        };
        expect_that!(
            requisites.text,
            starts_with("Satisfied QR-A and (COMP SCI 200")
        );
        expect_that!(requisites.coverage, eq(Coverage::Full));
        expect_that!(requisites.exclusions, elements_are![eq("COMP SCI 367")]);
        expect_that!(
            requisites.courses,
            contains((
                eq("COMP SCI/E C E 252"),
                some(field!(ListedCourse.id, eq(CS_252)))
            ))
        );
        expect_that!(
            requisites.courses.last(),
            some((eq("COMP SCI 367"), anything()))
        );
        expect_that!(requisites.source.page, some(eq(811)));
        expect_that!(requisites.source.column, some(eq(2)));
        expect_that!(requisites.source.edition, eq("guide-catalog:ay:2026-27:2"));
        expect_that!(
            requisites.since_edition.as_deref(),
            some(eq("guide-catalog:ay:2026-27:2"))
        );
    }

    #[gtest]
    #[tokio::test]
    async fn a_course_without_requisites_has_none() {
        let db = database().await;
        let Requisites::InCatalog(requisites) = get(&db, CS_252).await.unwrap() else {
            panic!("COMP SCI 252 is in the catalog");
        };
        expect_that!(requisites.coverage, eq(Coverage::None));
        expect_that!(requisites.text, eq("None"));
        // The text has read "None" since 2017-18, and the newest edition printing it is cited.
        expect_that!(
            requisites.since_edition.as_deref(),
            some(eq("guide-catalog:ay:2017-18:2"))
        );
        expect_that!(requisites.source.edition, eq("guide-catalog:ay:2026-27:2"));
    }

    #[gtest]
    #[tokio::test]
    async fn a_course_the_catalog_doesn_t_print_has_no_requisites() {
        let db = database().await;
        expect_that!(
            get(&db, "00000000-0000-0000-0000-000000000000")
                .await
                .unwrap(),
            eq(&Requisites::NotInCatalog)
        );
    }

    #[gtest]
    fn reads_listings_from_courses_and_placements_once() {
        let tree = serde_json::json!({"type": "or", "args": [
            {"type": "course", "code": "MATH 221"},
            {"type": "placement", "targets": ["MATH 221", "MATH 222"]},
            {"type": "standing", "levels": ["junior"]},
        ]});
        let mut listings = Vec::new();
        tree_listings(&tree, &mut listings);
        expect_that!(listings, elements_are![eq("MATH 221"), eq("MATH 222")]);
    }
}
