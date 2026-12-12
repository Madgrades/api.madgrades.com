//! Course descriptions as a search tier of their own: the courses whose
//! current Guide description, in course-db's `course_description_search`,
//! matches every word of a query and whose number, subjects and titles
//! don't. They rank after every course those match, and before courses that
//! match only some words, so "machine learning" finds COMP SCI 540
//! Introduction to Artificial Intelligence without a description match
//! outranking a title match.

use sqlx::SqliteConnection;

/// How many descriptions a word that no title has must be in to be taken
/// as a word rather than a typo: "crispr" is in 3, while most words in one
/// or two are misspellings or variant spellings of title words.
pub(super) const MIN_DESCRIPTIONS: i64 = 3;

/// The table of course descriptions, each numbered as its course's
/// `course_search` row.
pub(super) const TABLE: &str = "course_description_search";

/// The condition that a `course_search` row's course description matches the
/// FTS5 query bound to it.
pub(super) const DESCRIBED: &str = "course_search.rowid IN \
     (SELECT rowid FROM course_description_search WHERE course_description_search MATCH ?)";

/// The condition that a `course_search` row's course description doesn't
/// match the FTS5 query bound to it, for tiers after this one.
pub(super) const NOT_DESCRIBED: &str = "course_search.rowid NOT IN \
     (SELECT rowid FROM course_description_search WHERE course_description_search MATCH ?)";

/// The condition that a `course_search` row doesn't match the FTS5 query
/// bound to it, which leaves out the courses the tiers before have.
pub(super) const NOT_MATCHED: &str = "course_search.rowid NOT IN \
     (SELECT rowid FROM course_search WHERE course_search MATCH ?)";

/// The order of the tier's matches: courses taught lately first, most
/// students a year first, then the rest by all-time students. Every match
/// has every word in a text much longer than a title, so how well it
/// matches says little, and its BM25, scored a row at a time, would cost
/// as much as the rest of the search for a common word.
pub(super) fn relevance() -> (Vec<(&'static str, String)>, String) {
    let fields = vec![
        ("recent_graded", super::RECENT_GRADED.to_owned()),
        ("graded", "COALESCE(grades.graded, 0)".to_owned()),
    ];
    (fields, "recent_graded desc, graded desc".to_owned())
}

/// Whether the release has `course_description_search` and every row's
/// rowid is its course's `course_grades` rowid, as course-db builds it, so
/// a search can find a course's description by its `course_search` rowid.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub(crate) async fn searchable(conn: &mut SqliteConnection) -> sqlx::Result<bool> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'course_description_search')",
    )
    .fetch_one(&mut *conn)
    .await?;
    if !exists {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM course_description_search \
         LEFT JOIN course_grades AS grades ON course_description_search.rowid = grades.rowid \
         WHERE grades.course_id IS NOT course_description_search.course_id)",
    )
    .fetch_one(conn)
    .await
}
