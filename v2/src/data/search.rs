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

use rusqlite::{Connection, functions::FunctionFlags, params};

use super::{
    Reader, Result,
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
pub fn courses(reader: &Reader<'_>, query: &str, limit: usize) -> Result<Vec<String>> {
    search(reader, &COURSES, query, " OR ", limit)
}

/// Subjects whose abbreviation or name match all of `query`'s words, up to
/// `limit` of them.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub fn subjects(reader: &Reader<'_>, query: &str, limit: usize) -> Result<Vec<String>> {
    search(reader, &SUBJECTS, query, " AND ", limit)
}

/// Instructors whose names, or their nicknames, match all of `query`'s words,
/// up to `limit` of them.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub fn instructors(reader: &Reader<'_>, query: &str, limit: usize) -> Result<Vec<String>> {
    search(reader, &INSTRUCTORS, query, " AND ", limit)
}

/// How many results a page of search results has unless asked for another
/// number.
pub const DEFAULT_PAGE_SIZE: usize = 20;

/// A request for a page of search results.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchRequest {
    /// What to search for.
    pub query: String,
    /// How many results to return, [`DEFAULT_PAGE_SIZE`] for 0, and at most
    /// [`MAX_PAGE_SIZE`](super::queries::list::MAX_PAGE_SIZE).
    pub page_size: i32,
    /// The `next_page_token` of the previous page, or empty for the first.
    pub page_token: String,
}

/// The page of results `request` asks for from `search`, such as
/// [`courses`]: `db.read(|r| search::page(&request, |q, n| search::courses(r, q, n)))`.
///
/// `search` gets the query and how many results to find. That's never fewer
/// than [`FEW`], so whether a query's typos are corrected doesn't depend on
/// the page.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`](super::Error::InvalidArgument) if
/// `request`'s page size or token isn't valid, or `search`'s error.
pub fn page(
    request: &SearchRequest,
    search: impl FnOnce(&str, usize) -> Result<Vec<String>>,
) -> Result<Page<String>> {
    let paging = Paging::new(request.page_size, &request.page_token, DEFAULT_PAGE_SIZE)?;
    let found = search(&request.query, (paging.offset + paging.limit + 1).max(FEW))?;
    Ok(paging.page(found.into_iter().skip(paging.offset).collect()))
}

/// The words of each search table's index, loaded the first time a query
/// needs its typos corrected, and kept for as long as its database.
#[derive(Default)]
pub struct Vocabularies(Mutex<HashMap<&'static str, Arc<[String]>>>);

impl Vocabularies {
    fn get(&self, conn: &Connection, table: &'static str) -> Result<Arc<[String]>> {
        if let Some(words) = self.lock().get(table) {
            return Ok(Arc::clone(words));
        }
        let words: Arc<[String]> = conn
            .prepare(&format!("SELECT term FROM temp.{table}_vocabulary"))?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        self.lock().insert(table, Arc::clone(&words));
        Ok(words)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<&'static str, Arc<[String]>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Prepares a connection for searching: SQLite's `ln`, which rusqlite's
/// bundled SQLite leaves out, and an `fts5vocab` table of each search table's
/// words, for correcting typos.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub fn prepare(conn: &Connection) -> rusqlite::Result<()> {
    conn.create_scalar_function(
        "ln",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let x: f64 = ctx.get(0)?;
            Ok((x > 0.0).then(|| x.ln()))
        },
    )?;
    for index in INDEXES {
        let table = index.table;
        conn.execute_batch(&format!(
            "CREATE VIRTUAL TABLE IF NOT EXISTS temp.{table}_vocabulary \
             USING fts5vocab(main, {table}, row)"
        ))?;
    }
    Ok(())
}

fn search(
    reader: &Reader<'_>,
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
        reader,
        index,
        &join(words.iter().map(|w| term(w)), operator),
        limit,
    )?;
    if found.len() >= FEW.min(limit) {
        return Ok(found);
    }
    let vocabulary = reader.vocabularies().get(reader, index.table)?;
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
    run(reader, index, &join(corrected, operator), limit)
}

fn run(conn: &Connection, index: &Index, query: &str, limit: usize) -> Result<Vec<String>> {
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
    let ids = conn
        .prepare_cached(&sql)?
        .query_map(params![query, limit], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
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
