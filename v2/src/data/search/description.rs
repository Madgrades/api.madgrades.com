//! Course descriptions as a search tier of their own: the courses whose
//! current Guide description, in course-db's `course_description_search`,
//! matches every word of a query and whose number, subjects and titles
//! don't. They rank after every course those match, and before courses that
//! match only some words, so "machine learning" finds COMP SCI 540
//! Introduction to Artificial Intelligence without a description match
//! outranking a title match.

use super::{COURSES, POPULARITY};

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

/// The order of the tier's matches, as [`super::relevance`] gives a tier's:
/// courses taught lately first, most students first, then by how well the
/// description matches `every`, the FTS5 query for every word, weighted by
/// all-time popularity. Every match matches every word in a text much longer
/// than a title, so how close a match is says less than in a title tier.
pub(super) fn relevance(every: &str) -> (Vec<(&'static str, String)>, String) {
    let every = every.replace('\'', "''");
    let bm25 = format!(
        "(SELECT BM25({TABLE}) FROM {TABLE} WHERE {TABLE} MATCH '{every}' \
         AND {TABLE}.rowid = {courses}.rowid)",
        courses = COURSES.table,
    );
    let fields = vec![
        ("recent_graded", super::RECENT_GRADED.to_owned()),
        (
            "relevance",
            format!("{bm25} * (1 + {POPULARITY} * LN(1 + COALESCE(grades.graded, 0)))"),
        ),
    ];
    (fields, "recent_graded desc, relevance".to_owned())
}
