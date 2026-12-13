//! Course titles by their words, to find a course titled as a query without
//! comparing every match's title in SQL.

use std::collections::HashMap;

use super::{Database, Result};

/// The characters a course title's [`Titles::exact_title`] comparison
/// ignores, with letter case: those course-db's titles have between their
/// words.
const TITLE_PUNCTUATION: &[char] = &[
    ' ', '-', ':', '&', ',', '/', '(', ')', '.', '\'', '"', '?', ';', '+', '~', '@', '!', '\u{ad}',
];

/// A release's course titles, the full title if a course has one, by their
/// letters without [`TITLE_PUNCTUATION`] and in lower case, read once, when
/// the release opens: about 15,000 short strings.
pub struct Titles {
    by_key: HashMap<String, Vec<(String, String)>>,
}

impl Titles {
    /// Reads every course's title.
    ///
    /// # Errors
    ///
    /// Returns an error if SQLite fails.
    pub(in crate::data) async fn load(db: &Database) -> Result<Self> {
        let rows = sqlx::query_file!("src/data/search/titles/all.sql")
            .fetch_all(db.pool())
            .await?;
        Ok(Self::new(
            rows.into_iter().map(|row| (row.course_id, row.title)),
        ))
    }

    /// The titles of `courses`, each a course ID and its title.
    fn new(courses: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut by_key: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for (course_id, title) in courses {
            by_key
                .entry(bare(&title))
                .or_default()
                .push((course_id, title));
        }
        Self { by_key }
    }

    /// SQL that is 1 when a course is titled as `words`, the query's words
    /// with typos corrected, and 0 otherwise, for a query that joins the
    /// course as `course`. Case, spaces and [`TITLE_PUNCTUATION`] don't
    /// count, so "gender women bodies and health" is GEN&WS 103's title,
    /// Gender, Women, Bodies, and Health. BM25 counts a row's length across
    /// every column, so without it a cross-listed course's long subjects
    /// column pulls its title match down, and "machine learning" ranks
    /// PHYSICS 361 Machine Learning in Physics above COMP SCI 760 Machine
    /// Learning. It counts whenever the course was taught, so a title names
    /// its course as a subject and number does.
    ///
    /// The courses are found here, so SQLite compares IDs, not each match's
    /// title, and `None` when no course is titled as the words, which then
    /// leaves nothing to sort by. The comparison is SQLite's: `LOWER` and
    /// `LIKE` fold only ASCII letters.
    pub(super) fn exact_title(&self, words: &str) -> Option<String> {
        let key: String = words
            .chars()
            .filter(|c| !TITLE_PUNCTUATION.contains(c))
            .collect();
        let first = words.split(' ').next().unwrap_or_default();
        let ids: Vec<String> = self
            .by_key
            .get(&key)
            .into_iter()
            .flatten()
            .filter(|(_, title)| starts_with(title, first))
            // Course IDs are course-db's UUIDs; quotes are doubled anyway.
            .map(|(course_id, _)| format!("'{}'", course_id.replace('\'', "''")))
            .collect();
        (!ids.is_empty()).then(|| format!("(course.course_id IN ({}))", ids.join(", ")))
    }
}

/// `title` as the comparison sees it: lower case in ASCII letters only, as
/// SQLite's `LOWER` makes it, without [`TITLE_PUNCTUATION`].
fn bare(title: &str) -> String {
    title
        .to_ascii_lowercase()
        .chars()
        .filter(|c| !TITLE_PUNCTUATION.contains(c))
        .collect()
}

/// Whether `title` starts with `prefix` as SQLite's `LIKE 'prefix%'` finds
/// it, ASCII letters in either case. A title starting with the first word is
/// the only kind worth comparing.
fn starts_with(title: &str, prefix: &str) -> bool {
    title
        .as_bytes()
        .get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix.as_bytes()))
}

#[cfg(test)]
mod tests;
