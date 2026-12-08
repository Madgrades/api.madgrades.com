//! Searches course-db's FTS5 tables, returning IDs best match first. It's a
//! port of course-db's `Search`, whose tests it shares.
//!
//! Words match the start of indexed words ("calc" finds "Calculus"), whole
//! words ranking higher, except numbers and words of one or two letters, which
//! match whole words, so "cs" finds Computer Sciences' initials and not every
//! word starting with "cs". A word attached to a number is split from it:
//! "math340" is "math 340".
//!
//! When a query finds fewer than [`FEW`] results, each word of four or more
//! letters also matches the indexed words one typo away, a letter added,
//! removed, changed or two swapped.

use std::{
    collections::HashMap,
    iter,
    sync::{Arc, Mutex, PoisonError},
};

use sqlx::{AssertSqlSafe, SqliteConnection, SqlitePool};

use super::{
    Database, Error, Result,
    queries::{Page, list::Paging},
};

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

/// Courses whose number, subjects or titles match any of `query`'s words,
/// more matches first, up to `limit` of them.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn courses(db: &Database, query: &str, limit: usize) -> Result<Vec<String>> {
    search(db, &COURSES, query, " OR ", limit).await
}

/// Subjects whose abbreviation or name match all of `query`'s words, up to
/// `limit` of them.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn subjects(db: &Database, query: &str, limit: usize) -> Result<Vec<String>> {
    search(db, &SUBJECTS, query, " AND ", limit).await
}

/// Instructors whose names, or their nicknames, match all of `query`'s words,
/// up to `limit` of them.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn instructors(db: &Database, query: &str, limit: usize) -> Result<Vec<String>> {
    search(db, &INSTRUCTORS, query, " AND ", limit).await
}

/// How many results a page of search results has unless asked for another
/// number.
pub const DEFAULT_PAGE_SIZE: usize = 20;

/// A request for a page of search results, parsed from its wire fields by
/// [`SearchRequest::parse`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchRequest {
    query: String,
    paging: Paging,
}

impl SearchRequest {
    /// Parses a search's `query`, which can't be empty, `page_size`, with 0
    /// for [`DEFAULT_PAGE_SIZE`] and at most
    /// [`MAX_PAGE_SIZE`](super::queries::list::MAX_PAGE_SIZE), and
    /// `page_token`, the previous page's `next_page_token` or empty for the
    /// first.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidArgument`] if any of them isn't valid.
    pub fn parse(query: &str, page_size: i32, page_token: &str) -> Result<Self> {
        if query.trim().is_empty() {
            return Err(Error::InvalidArgument("query is required.".to_owned()));
        }
        Ok(Self {
            query: query.to_owned(),
            paging: Paging::new(page_size, page_token, DEFAULT_PAGE_SIZE)?,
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
    search: impl AsyncFnOnce(&str, usize) -> Result<Vec<String>>,
) -> Result<Page<String>> {
    let paging = request.paging;
    let found = search(&request.query, (paging.offset + paging.limit + 1).max(FEW)).await?;
    Ok(paging.page(found.into_iter().skip(paging.offset).collect()))
}

/// The words of each search table's index, loaded the first time a query
/// needs its typos corrected, and kept for as long as its database.
#[derive(Default)]
pub struct Vocabularies(Mutex<HashMap<&'static str, Arc<[String]>>>);

impl Vocabularies {
    async fn get(&self, pool: &SqlitePool, table: &'static str) -> Result<Arc<[String]>> {
        if let Some(words) = self.lock().get(table) {
            return Ok(Arc::clone(words));
        }
        // The table's name is one of the constants above, not input.
        let sql = format!("SELECT term FROM temp.{table}_vocabulary");
        let words: Vec<String> = sqlx::query_scalar(AssertSqlSafe(sql))
            .fetch_all(pool)
            .await?;
        let words: Arc<[String]> = words.into();
        self.lock().insert(table, Arc::clone(&words));
        Ok(words)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<&'static str, Arc<[String]>>> {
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

async fn search(
    db: &Database,
    index: &'static Index,
    query: &str,
    operator: &str,
    limit: usize,
) -> Result<Vec<String>> {
    let words = query_words(query);
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let found = run(
        db.pool(),
        index,
        &join(words.iter().map(|w| term(w)), operator),
        limit,
    )
    .await?;
    if found.len() >= FEW.min(limit) {
        return Ok(found);
    }
    let vocabulary = db.vocabularies().get(db.pool(), index.table).await?;
    let corrected = words.iter().map(|word| {
        let typos: Vec<String> = if word.chars().count() < 4 || is_number(word) {
            Vec::new()
        } else {
            vocabulary
                .iter()
                .filter(|indexed| one_typo_apart(word, indexed))
                .map(|typo| format!("\"{typo}\""))
                .collect()
        };
        format!("({})", join(iter::once(term(word)).chain(typos), " OR "))
    });
    let corrected = join(corrected, operator);
    run(db.pool(), index, &corrected, limit).await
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
/// adjacent letters swapped.
pub(crate) fn one_typo_apart(a: &str, b: &str) -> bool {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a == b || a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let (x, y) = (&a[prefix..], &b[prefix..]);
    match x.len().cmp(&y.len()) {
        std::cmp::Ordering::Equal => {
            x[1..] == y[1..] || (x.len() >= 2 && x[0] == y[1] && x[1] == y[0] && x[2..] == y[2..])
        }
        std::cmp::Ordering::Greater => x[1..] == *y,
        std::cmp::Ordering::Less => y[1..] == *x,
    }
}

#[cfg(test)]
mod tests;
