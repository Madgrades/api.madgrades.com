//! Searches course-db's FTS5 tables, returning IDs best match first. It's a
//! port of course-db's `Search`, whose tests it shares.
//!
//! Words match the start of indexed words ("calc" finds "Calculus"), whole
//! words ranking higher, except numbers and words of one or two letters, which
//! match whole words, so "cs 577" finds Computer Sciences' initials and not
//! every word starting with "cs". The last word is a prefix whatever its
//! length, since it may be half typed, when matching every word: "comp sc"
//! finds COMP SCI. A word attached to a number is split from it:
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
//!
//! A course search can also be filtered and sorted like a List method, in the
//! same SQL as its FTS5 query, so a filter narrows every match and not a page
//! of them ([`courses`]).

mod typos;

use std::{
    collections::{HashMap, HashSet},
    iter,
    sync::{Arc, Mutex, PoisonError},
};

use sqlx::{AssertSqlSafe, FromRow, SqliteConnection, SqlitePool, sqlite::SqliteRow};
use tokio::task::spawn_blocking;

use self::typos::TypoIndex;
use super::{
    Database, Error, Result,
    queries::{
        ListRequest, Page,
        list::{FilterField, Paging, Plan, page_token::RequestKey},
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

impl Index {
    /// How well a row matches, lower first, for a query that joins the
    /// index's grade totals as `g`.
    fn rank(&self) -> String {
        let Self { table, weights, .. } = self;
        format!("bm25({table}, 0, {weights}) * (1 + {POPULARITY} * ln(1 + coalesce(g.graded, 0)))")
    }
}

const INDEXES: [&Index; 3] = [&COURSES, &SUBJECTS, &INSTRUCTORS];

/// A search's query, as its distinct words in the order they first appear,
/// and which of them was typed last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    words: Vec<String>,
    last: usize,
}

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
        let mut last = 0;
        for word in query_words(query) {
            last = words.iter().position(|w| *w == word).unwrap_or_else(|| {
                words.push(word);
                words.len() - 1
            });
        }
        if words.len() > MAX_WORDS {
            return Err(Error::InvalidArgument(format!(
                "query can have at most {MAX_WORDS} different words."
            )));
        }
        Ok(Self { words, last })
    }

    /// Each word as an FTS5 term, for matching every word: the last word
    /// typed is a prefix whatever its length, since someone may still be
    /// typing it, so "comp sc" finds COMP SCI and "comp sci 57" its 57x
    /// courses. A lone letter isn't, since it would match most courses.
    fn every_terms(&self) -> Vec<String> {
        let lone_letter = self.words.len() == 1
            && self.words[0].chars().count() == 1
            && !is_number(&self.words[0]);
        self.words
            .iter()
            .enumerate()
            .map(|(i, word)| term(word, i == self.last && !lone_letter))
            .collect()
    }

    /// Each word as an FTS5 term, for matching any word: a half-typed last
    /// word only narrows the others' matches, so it's a prefix only as any
    /// word is. With one word, matching any is matching every.
    fn any_terms(&self) -> Vec<String> {
        if self.words.len() == 1 {
            self.every_terms()
        } else {
            self.words.iter().map(|word| term(word, false)).collect()
        }
    }
}

/// A query's FTS5 queries: its words' terms joined to match every word, and
/// to match any.
struct Match {
    every: String,
    any: String,
}

impl Match {
    fn new(every: Vec<String>, any: Vec<String>) -> Self {
        Self {
            every: join(every.into_iter(), " AND "),
            any: join(any.into_iter(), " OR "),
        }
    }
}

/// Subjects whose abbreviation or name match all of `query`'s words, up to
/// `limit` of them.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn subjects(db: &Database, query: &Query, limit: usize) -> Result<Vec<String>> {
    search(db, &SUBJECTS, query, false, limit).await
}

/// Instructors whose names, or their nicknames, match all of `query`'s words,
/// up to `limit` of them.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn instructors(db: &Database, query: &Query, limit: usize) -> Result<Vec<String>> {
    search(db, &INSTRUCTORS, query, false, limit).await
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
/// [`subjects`]: `search::page(&request, async |q, n| search::subjects(&db, q, n).await)`.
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

/// A request for a page of courses that match a query, filtered and sorted
/// like a List method's, parsed from its wire fields by
/// [`CourseSearchRequest::parse`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CourseSearchRequest {
    query: Query,
    list: ListRequest,
}

impl CourseSearchRequest {
    /// Parses a course search's `query`, `page_size`, `page_token` and `skip`
    /// as [`SearchRequest::parse`] does, and its `order_by` and `filter` as
    /// [`ListRequest::parse`] does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidArgument`] if any of them isn't valid.
    pub fn parse(
        query: &str,
        page_size: i32,
        page_token: &str,
        skip: i32,
        order_by: &str,
        filter: &str,
    ) -> Result<Self> {
        let key = RequestKey::of(&["search", query, order_by, filter]);
        let query = Query::parse(query)?;
        let paging = Paging::new(page_size, page_token, skip, DEFAULT_PAGE_SIZE, key)?;
        Ok(Self {
            query,
            list: ListRequest::with_paging(paging, order_by, filter)?,
        })
    }
}

/// The page of courses that match `request`'s query, its filter by
/// `filters`, those that match every word first, each group best match
/// first unless it sorts them by `order`, with how
/// many match in all. Each row is a `T` read from `select`, which must
/// select from `course_search s` and join the course's grade totals as `g`,
/// for the ranking.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request`'s order or filter isn't
/// valid for `order` and `filters`, or an error if SQLite fails.
pub(crate) async fn courses<T>(
    db: &Database,
    request: &CourseSearchRequest,
    select: &'static str,
    order: &[(&str, &str)],
    filters: &[FilterField],
) -> Result<Page<T>>
where
    T: for<'r> FromRow<'r, SqliteRow> + Send + Unpin,
{
    let rank = COURSES.rank();
    let relevance = [("relevance", rank.as_str())];
    let plan = if request.list.is_ordered() {
        Plan::new(&request.list, order, filters, "", "s.course_id")?
    } else {
        Plan::new(
            &request.list,
            &relevance,
            filters,
            "relevance",
            "s.course_id",
        )?
    };
    // Without a filter, the FTS5 table alone counts the matches, without
    // reading each one's course.
    let plan = if request.list.is_filtered() {
        plan
    } else {
        plan.counting_from("SELECT 1 FROM course_search")
    };
    let plan = &plan.in_one_query();
    // Courses that match every word come first, as in `search`, and when
    // sorted, each group is sorted, so "comp sci 5" by number lists COMP SCI
    // 5xx before courses that only match "sci". With one word, every match
    // matches every word.
    let all_first = request.query.words.len() > 1;
    let found = with_typos(db, &COURSES, &request.query, FEW, |m| async move {
        let mut plan = plan.clone().and("course_search MATCH ?", m.any);
        if all_first {
            plan = plan.first(
                "s.rowid IN (SELECT rowid FROM course_search WHERE course_search MATCH ?)",
                m.every,
            );
        }
        let page = plan.page::<T>(db, select).await?;
        let count = usize::try_from(page.total_size.unwrap_or_default()).unwrap_or(usize::MAX);
        Ok((page, count))
    })
    .await?;
    Ok(found.unwrap_or(Page {
        items: Vec::new(),
        next_page_token: None,
        total_size: Some(0),
    }))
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

/// The IDs that match every one of `query`'s words, then, if `or_any`,
/// those that match any of them, without repeats, up to `limit` of them,
/// retried with typos corrected if they're fewer than [`FEW`].
async fn search(
    db: &Database,
    index: &'static Index,
    query: &Query,
    or_any: bool,
    limit: usize,
) -> Result<Vec<String>> {
    let single = query.words.len() == 1;
    let found = with_typos(db, index, query, FEW.min(limit), |m| async move {
        let mut found = run(db.pool(), index, &m.every, limit).await?;
        // With one word, matching any is matching every.
        if or_any && !single && found.len() < limit {
            let mut seen: HashSet<String> = found.iter().cloned().collect();
            for id in run(db.pool(), index, &m.any, limit).await? {
                if seen.insert(id.clone()) {
                    found.push(id);
                }
            }
            found.truncate(limit);
        }
        let count = found.len();
        Ok((found, count))
    })
    .await?;
    Ok(found.unwrap_or_default())
}

/// What `matches` finds with `query`'s words as FTS5 terms, or, when that
/// matches fewer than `enough`, with each word's typos corrected. `matches`
/// gets the FTS5 queries and returns what it found and how many rows
/// matched. A query without words finds nothing, `None`.
// `matches` is a closure returning a future, not an `AsyncFn`, whose
// futures the compiler can't yet prove `Send` for every lifetime.
async fn with_typos<T, F>(
    db: &Database,
    index: &'static Index,
    query: &Query,
    enough: usize,
    matches: impl Fn(Match) -> F,
) -> Result<Option<T>>
where
    F: Future<Output = Result<(T, usize)>>,
{
    if query.words.is_empty() {
        return Ok(None);
    }
    let (found, count) = matches(Match::new(query.every_terms(), query.any_terms())).await?;
    if count >= enough {
        return Ok(Some(found));
    }
    let typo_index = db.vocabularies().get(db.pool(), index.table).await?;
    let correct = |terms: Vec<String>| -> Vec<String> {
        terms
            .into_iter()
            .zip(&query.words)
            .map(|(term, word)| {
                let typos: Vec<String> = if word.chars().count() < 4 || is_number(word) {
                    Vec::new()
                } else {
                    typo_index
                        .one_typo_from(word)
                        .map(|typo| format!("\"{typo}\""))
                        .collect()
                };
                format!("({})", join(iter::once(term).chain(typos), " OR "))
            })
            .collect()
    };
    let corrected = Match::new(correct(query.every_terms()), correct(query.any_terms()));
    let (found, _) = matches(corrected).await?;
    Ok(Some(found))
}

/// The IDs that match an FTS5 query, best first. The SQL is the index's
/// constants; the query and limit are bound parameters.
async fn run(pool: &SqlitePool, index: &Index, query: &str, limit: usize) -> Result<Vec<String>> {
    let Index {
        table, id, grades, ..
    } = index;
    let rank = index.rank();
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
/// a prefix. Numbers and words under three letters match only whole words
/// unless they're the `last` word typed.
fn term(word: &str, last: bool) -> String {
    if !last && (word.chars().count() < 3 || is_number(word)) {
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
