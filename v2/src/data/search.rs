//! Searches course-db's FTS5 tables, returning IDs best match first. It's a
//! port of course-db's `Search`, whose tests it shares.
//!
//! Words match the start of indexed words ("calc" finds "Calculus"), whole
//! words ranking higher, except numbers and words of one or two letters, which
//! match whole words, so "cs" finds Computer Sciences' initials and not every
//! word starting with "cs". A word attached to a number is split from it:
//! "math340" is "math 340".
//!
//! Courses that match every word rank first, then those that match some of
//! them; subjects and instructors must match every word.
//!
//! When a query finds fewer than [`FEW`] results, each word of four or more
//! letters also matches the indexed words one typo away, a letter added,
//! removed, changed or two swapped, which a [`TypoIndex`] finds without
//! reading the whole vocabulary.
//!
//! A query has at most [`MAX_QUERY_BYTES`] and [`MAX_WORDS`] distinct words,
//! since each word adds terms to the FTS5 query, whose cost grows faster than
//! its terms.

mod typos;

use std::{
    collections::{HashMap, HashSet},
    iter,
    sync::{Arc, Mutex, PoisonError},
};

use sqlx::{AssertSqlSafe, SqliteConnection, SqlitePool};
use tokio::task::spawn_blocking;

use self::typos::TypoIndex;
use super::{
    Database, Error, Result,
    queries::{
        Page,
        list::{Paging, page_token::RequestKey},
    },
};

/// The longest query, in bytes: several times a long course title.
pub const MAX_QUERY_BYTES: usize = 200;

/// The most distinct words a query can have. A course's number, subject and
/// a few title words are well under it.
pub const MAX_WORDS: usize = 10;

/// Below this many results, a query is retried with typos corrected.
pub const FEW: usize = 5;

/// How much popularity boosts a match: a course with 10,000 graded students
/// ranks as if it matched about twice as well as one with none.
const POPULARITY: f64 = 0.1;

/// A search table, ranked by BM25 with each indexed column's weights, and
/// boosted by how many graded students its `grades` table counts.
struct Index {
    table: &'static str,
    id: &'static str,
    grades: &'static str,
    weights: &'static str,
}

// A match in a course's number counts most, then in its subjects, then its
// titles. Synonyms count least, so "Calculus 2" ranks above "Calculus II" for
// "calculus 2".
const COURSES: Index = Index {
    table: "course_search",
    id: "course_id",
    grades: "course_grades",
    weights: "4.0, 2.0, 1.0, 0.5",
};
const SUBJECTS: Index = Index {
    table: "subject_search",
    id: "subject_code",
    grades: "subject_grades",
    weights: "2.0, 1.0, 0.5",
};
const INSTRUCTORS: Index = Index {
    table: "instructor_search",
    id: "instructor_id",
    grades: "instructor_grades",
    weights: "1.0, 0.5",
};

const INDEXES: [&Index; 3] = [&COURSES, &SUBJECTS, &INSTRUCTORS];

/// A search's query, as its distinct words in the order they first appear.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query(Vec<String>);

impl Query {
    /// Parses a search's `query`, which can't be empty, longer than
    /// [`MAX_QUERY_BYTES`] or have more than [`MAX_WORDS`] distinct words. A
    /// query of only punctuation has no words, and finds nothing.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidArgument`] if it isn't valid.
    pub fn parse(query: &str) -> Result<Self> {
        if query.trim().is_empty() {
            return Err(Error::InvalidArgument("query is required.".to_owned()));
        }
        if query.len() > MAX_QUERY_BYTES {
            return Err(Error::InvalidArgument(format!(
                "query can be at most {MAX_QUERY_BYTES} bytes."
            )));
        }
        let mut words: Vec<String> = Vec::new();
        for word in query_words(query) {
            if !words.contains(&word) {
                words.push(word);
            }
        }
        if words.len() > MAX_WORDS {
            return Err(Error::InvalidArgument(format!(
                "query can have at most {MAX_WORDS} different words."
            )));
        }
        Ok(Self(words))
    }
}

/// Courses whose number, subjects or titles match all of `query`'s words,
/// then those that match any of them, up to `limit` of them. Matching every
/// word comes first so "math 222" puts MATH 222 above the many courses that
/// only match "math".
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn courses(db: &Database, query: &Query, limit: usize) -> Result<Vec<String>> {
    search(db, &COURSES, query, &[" AND ", " OR "], limit).await
}

/// Subjects whose abbreviation or name match all of `query`'s words, up to
/// `limit` of them.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn subjects(db: &Database, query: &Query, limit: usize) -> Result<Vec<String>> {
    search(db, &SUBJECTS, query, &[" AND "], limit).await
}

/// Instructors whose names, or their nicknames, match all of `query`'s words,
/// up to `limit` of them.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn instructors(db: &Database, query: &Query, limit: usize) -> Result<Vec<String>> {
    search(db, &INSTRUCTORS, query, &[" AND "], limit).await
}

/// How many results a page of search results has unless asked for another
/// number.
pub const DEFAULT_PAGE_SIZE: usize = 20;

/// A request for a page of search results, parsed from its wire fields by
/// [`SearchRequest::parse`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchRequest {
    query: Query,
    paging: Paging,
}

impl SearchRequest {
    /// Parses a search's `query`, as [`Query::parse`] does, `page_size`,
    /// with 0 for [`DEFAULT_PAGE_SIZE`] and at most
    /// [`MAX_PAGE_SIZE`](super::queries::list::MAX_PAGE_SIZE), and
    /// `page_token`, the previous page's `next_page_token` for the same
    /// query or empty for the first, and `skip`, how many results to pass
    /// over after the token's offset, as [`Paging::new`] reads it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidArgument`] if any of them isn't valid.
    pub fn parse(query: &str, page_size: i32, page_token: &str, skip: i32) -> Result<Self> {
        let key = RequestKey::of(&["search", query]);
        Ok(Self {
            query: Query::parse(query)?,
            paging: Paging::new(page_size, page_token, skip, DEFAULT_PAGE_SIZE, key)?,
        })
    }
}

/// The page of results `request` asks for from `search`, such as
/// [`courses`]: `search::page(&request, async |q, n| search::courses(&db, q, n).await)`.
///
/// `search` gets the query and how many results to find. That's never fewer
/// than [`FEW`], so whether a query's typos are corrected doesn't depend on
/// the page.
///
/// # Errors
///
/// Returns `search`'s error.
pub async fn page(
    request: &SearchRequest,
    search: impl AsyncFnOnce(&Query, usize) -> Result<Vec<String>>,
) -> Result<Page<String>> {
    let paging = request.paging;
    let found = search(&request.query, paging.end().max(FEW)).await?;
    Ok(paging.page(found.into_iter().skip(paging.offset).collect()))
}

/// Each search table's [`TypoIndex`] of its words, built the first time a
/// query needs its typos corrected, and kept for as long as its database.
#[derive(Default)]
pub struct Vocabularies(Mutex<HashMap<&'static str, Arc<TypoIndex>>>);

impl Vocabularies {
    async fn get(&self, pool: &SqlitePool, table: &'static str) -> Result<Arc<TypoIndex>> {
        if let Some(index) = self.lock().get(table) {
            return Ok(Arc::clone(index));
        }
        // The table's name is one of the constants above, not input.
        let sql = format!("SELECT term FROM temp.{table}_vocabulary");
        let words: Vec<String> = sqlx::query_scalar(AssertSqlSafe(sql))
            .fetch_all(pool)
            .await?;
        // Building takes tens of milliseconds for the largest vocabulary, too
        // long to hold a runtime worker.
        let index = Arc::new(spawn_blocking(move || TypoIndex::new(words)).await?);
        self.lock().insert(table, Arc::clone(&index));
        Ok(index)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<&'static str, Arc<TypoIndex>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Prepares a connection for searching: an `fts5vocab` table of each search
/// table's words, for correcting typos. Temporary tables belong to their
/// connection, so each new one needs this.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn prepare(conn: &mut SqliteConnection) -> sqlx::Result<()> {
    for index in INDEXES {
        let table = index.table;
        // The table's name is one of the constants above, not input.
        let sql = format!(
            "CREATE VIRTUAL TABLE IF NOT EXISTS temp.{table}_vocabulary \
             USING fts5vocab(main, {table}, row)"
        );
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// The IDs that match `query`'s words joined by each of `operators` in turn,
/// each one's results after the previous ones', retried with typos corrected
/// if they're fewer than [`FEW`].
async fn search(
    db: &Database,
    index: &'static Index,
    query: &Query,
    operators: &[&str],
    limit: usize,
) -> Result<Vec<String>> {
    let words = &query.0;
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let terms: Vec<String> = words.iter().map(|w| term(w)).collect();
    let found = run_each(db.pool(), index, &terms, operators, limit).await?;
    if found.len() >= FEW.min(limit) {
        return Ok(found);
    }
    let typo_index = db.vocabularies().get(db.pool(), index.table).await?;
    let corrected: Vec<String> = words
        .iter()
        .map(|word| {
            let typos: Vec<String> = if word.chars().count() < 4 || is_number(word) {
                Vec::new()
            } else {
                typo_index
                    .one_typo_from(word)
                    .map(|typo| format!("\"{typo}\""))
                    .collect()
            };
            format!("({})", join(iter::once(term(word)).chain(typos), " OR "))
        })
        .collect();
    run_each(db.pool(), index, &corrected, operators, limit).await
}

/// The IDs that match `terms` joined by each of `operators` in turn, without
/// repeats, up to `limit` of them. A query with one term is the same with any
/// operator, so it runs once.
async fn run_each(
    pool: &SqlitePool,
    index: &Index,
    terms: &[String],
    operators: &[&str],
    limit: usize,
) -> Result<Vec<String>> {
    let operators = if terms.len() == 1 {
        &operators[..operators.len().min(1)]
    } else {
        operators
    };
    let mut found: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for operator in operators {
        if found.len() >= limit {
            break;
        }
        let query = join(terms.iter().cloned(), operator);
        for id in run(pool, index, &query, limit).await? {
            if seen.insert(id.clone()) {
                found.push(id);
            }
        }
    }
    found.truncate(limit);
    Ok(found)
}

/// The IDs that match an FTS5 query, best first. The SQL is the index's
/// constants; the query and limit are bound parameters.
async fn run(pool: &SqlitePool, index: &Index, query: &str, limit: usize) -> Result<Vec<String>> {
    let Index {
        table,
        id,
        grades,
        weights,
    } = index;
    let rank =
        format!("bm25({table}, 0, {weights}) * (1 + {POPULARITY} * ln(1 + coalesce(g.graded, 0)))");
    let sql = format!(
        "SELECT s.{id} FROM {table} s LEFT JOIN {grades} g USING ({id}) \
         WHERE {table} MATCH ?1 ORDER BY {rank}, s.{id} LIMIT ?2"
    );
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let ids = sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(query)
        .bind(limit)
        .fetch_all(pool)
        .await?;
    Ok(ids)
}

fn join(parts: impl Iterator<Item = String>, separator: &str) -> String {
    parts.collect::<Vec<_>>().join(separator)
}

/// A word as an FTS5 query. A whole-word match counts twice, so it ranks above
/// a prefix.
fn term(word: &str) -> String {
    if word.chars().count() < 3 || is_number(word) {
        format!("\"{word}\"")
    } else {
        format!("(\"{word}\" OR \"{word}\"*)")
    }
}

fn is_number(word: &str) -> bool {
    word.chars().all(char::is_numeric)
}

/// A query's words: its letters and numbers, lowercase, with words split from
/// the numbers they're attached to.
pub(crate) fn query_words(query: &str) -> Vec<String> {
    let mut split = String::with_capacity(query.len());
    let mut previous = None;
    for c in query.chars() {
        let class = class(c);
        if let (Some(previous), Some(class)) = (previous, class)
            && previous != class
        {
            split.push(' ');
        }
        split.push(c);
        previous = class;
    }
    words(&split)
}

/// `text`'s words as course-db's tokenizer splits them, lowercase.
pub(crate) fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c| class(c).is_none())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Letter,
    Number,
}

fn class(c: char) -> Option<Class> {
    if c.is_alphabetic() {
        Some(Class::Letter)
    } else if c.is_numeric() {
        Some(Class::Number)
    } else {
        None
    }
}

/// Whether `a` becomes `b` with one letter added, removed or changed, or two
/// adjacent letters swapped. It compares in place, without allocating, since
/// it runs for every candidate a [`TypoIndex`] finds.
pub(crate) fn one_typo_apart(a: &str, b: &str) -> bool {
    // Skip the common prefix by characters, so a letter's bytes aren't split.
    let prefix: usize = a
        .chars()
        .zip(b.chars())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum();
    let (a, b) = (&a[prefix..], &b[prefix..]);
    let (mut a_rest, mut b_rest) = (a.chars(), b.chars());
    let (a_first, b_first) = (a_rest.next(), b_rest.next());
    let (a_rest, b_rest) = (a_rest.as_str(), b_rest.as_str());
    match (a_first, b_first) {
        // The same word.
        (None, None) => false,
        // A last letter added or removed.
        (Some(_), None) | (None, Some(_)) => a_rest.is_empty() && b_rest.is_empty(),
        (Some(a_first), Some(b_first)) => {
            let swapped = || {
                let (mut a_next, mut b_next) = (a_rest.chars(), b_rest.chars());
                a_next.next() == Some(b_first)
                    && b_next.next() == Some(a_first)
                    && a_next.as_str() == b_next.as_str()
            };
            // Changed, added to `b`, removed from `b`, or swapped.
            a_rest == b_rest || a_rest == b || b_rest == a || swapped()
        }
    }
}

#[cfg(test)]
mod tests;
