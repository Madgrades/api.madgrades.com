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
//! Every word of four or more letters also matches the indexed words a typo
//! away, a letter added, removed, changed or two neighbors swapped, or two
//! typos for words of six or more letters; numbers never do. A [`Vocabulary`]
//! of each search table's words finds them with a Levenshtein automaton. A
//! match with typos ranks after every exact one, in tiers: courses that match
//! every word as typed first, then every word with typos, then some words as
//! typed, then some with typos, each tier best match first. Subjects and
//! instructors must match every word, as typed and then with typos.
//!
//! Within a tier, a course titled exactly as the query comes first, then
//! those that match the words best, then courses taught lately, most
//! students first, then the rest ([`relevance`]).
//!
//! A query has at most [`MAX_QUERY_BYTES`] and [`MAX_WORDS`] distinct words,
//! since each word adds terms to the FTS5 query, whose cost grows faster than
//! its terms.
//!
//! A course search can also be filtered and sorted like a List method, in the
//! same SQL as its FTS5 query, so a filter narrows every match and not a page
//! of them ([`courses`]).

mod designations;
mod exact;
mod programs;
mod tiers;
mod vocabulary;

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError},
};

use sqlx::{AssertSqlSafe, FromRow, SqliteConnection, SqlitePool, sqlite::SqliteRow};
use tokio::task::spawn_blocking;

pub use self::{
    designations::{DesignatedCourses, Designation, Designations, courses_with_all, slug},
    exact::{ExactMatch, exact_match},
    programs::{Found as FoundPrograms, Programs},
};
use self::{
    parts::{Part, matching, parts},
    tiers::Match,
    vocabulary::Vocabulary,
};
use super::{
    Database, Error, Result,
    queries::{
        ListRequest, Page, course_summaries, ids_json,
        list::{FilterField, Paging, Plan, Value, page_token::RequestKey},
    },
};

/// The longest query, in bytes: several times a long course title.
pub const MAX_QUERY_BYTES: usize = 200;

/// The most distinct words a query can have. A course's number, subject and
/// a few title words are well under it.
pub const MAX_WORDS: usize = 10;

/// How much popularity boosts a match: a course with 10,000 graded students
/// ranks as if it matched about twice as well as one with none.
const POPULARITY: f64 = 0.1;

/// The share of a tier's best BM25 score a match needs to count as matching
/// about as well ([`relevance`]). Half keeps a title that has the word,
/// such as ECON 310 Statistics: Measurement in Economics for "statistics",
/// with the subject's own courses, and leaves behind a match only in a long
/// subject name, such as COUN PSY 115 for "psych".
const CLOSE_MATCH: f64 = 0.5;

/// The characters a course title's [`exact_title`] comparison ignores, with
/// letter case: those course-db's titles have between their words.
const TITLE_PUNCTUATION: &[char] = &[
    ' ', '-', ':', '&', ',', '/', '(', ')', '.', '\'', '"', '?', ';', '+', '~', '@', '!', '\u{ad}',
];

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
    /// How well a row matches its words, lower first.
    fn bm25(&self) -> String {
        let Self { table, weights, .. } = self;
        format!("BM25({table}, 0, {weights})")
    }

    /// How well a row matches, lower first, for a query that joins the
    /// index's grade totals as `grades`.
    fn rank(&self) -> String {
        format!(
            "{} * (1 + {POPULARITY} * LN(1 + COALESCE(grades.graded, 0)))",
            self.bm25()
        )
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

impl Query {
    /// The query with each word that no indexed word is, or starts with when
    /// FTS5 matches it as a prefix, replaced by the most common indexed word
    /// fewest typos from it, or `None` when no word is replaced. It's what a
    /// search shows it searched for: "theatrre 100" is "theatre 100".
    pub(crate) fn corrected(&self, vocabulary: &Vocabulary) -> Option<String> {
        let mut changed = false;
        let words: Vec<String> = self
            .words
            .iter()
            .enumerate()
            .map(|(i, word)| {
                if self.is_indexed(i, vocabulary) {
                    return word.clone();
                }
                match vocabulary.near(word).into_iter().next() {
                    Some(near) => {
                        changed = true;
                        near.word
                    }
                    None => word.clone(),
                }
            })
            .collect();
        changed.then(|| words.join(" "))
    }

    /// Whether the `i`th word matches an indexed word as its FTS5 term
    /// matches: whole, or as a prefix where [`term`] makes it one.
    fn is_indexed(&self, i: usize, vocabulary: &Vocabulary) -> bool {
        let word = &self.words[i];
        let prefix = i == self.last || (word.chars().count() >= 3 && !is_number(word));
        vocabulary.has(word, prefix)
    }

    /// Whether every word in the query matches an indexed word in `vocabulary`
    /// without typo fallback.
    pub(crate) fn all_words_indexed(&self, vocabulary: &Vocabulary) -> bool {
        !self.words.is_empty() && (0..self.words.len()).all(|i| self.is_indexed(i, vocabulary))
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
/// `search` gets the query and how many results to find, up to the end of
/// the page and one more.
///
/// # Errors
///
/// Returns `search`'s error.
pub async fn page(
    request: &SearchRequest,
    search: impl AsyncFnOnce(&Query, usize) -> Result<Vec<String>>,
) -> Result<Page<String>> {
    let paging = request.paging;
    let found = search(&request.query, paging.end()).await?;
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

impl CourseSearchRequest {
    /// A course search from an already-parsed `query` and `list`.
    pub(crate) fn from_query(query: Query, list: ListRequest) -> Self {
        Self { query, list }
    }
}

/// A course search's `SELECT`, from `course_search` joined to the course's
/// grade totals as `grades`, which the ranking reads, and its course as
/// `course`: `by_rowid` joins `grades` by rowid, for a release whose `course_search` and
/// `course_grades` number each course's rows alike ([`rowids_match`]), and
/// `by_course_id` by course ID, for any release.
pub(crate) struct Select {
    pub(crate) by_rowid: &'static str,
    pub(crate) by_course_id: &'static str,
}

/// Whether every `course_search` row's rowid is its course's `course_grades`
/// rowid, so a search can join the two by rowid, a lookup by key, instead of
/// reading each match's course ID from the FTS5 table, which costs as much
/// as ranking it. course-db's releases build both in the same order; this
/// checks it, since the schema doesn't say so.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn rowids_match(pool: &SqlitePool) -> Result<bool> {
    let missing: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM course_search \
         LEFT JOIN course_grades AS grades ON course_search.rowid = grades.rowid \
         WHERE grades.course_id IS NOT course_search.course_id)",
    )
    .fetch_one(pool)
    .await?;
    Ok(!missing)
}

/// The result of a course search, including whether any match came from
/// matching every word of the query (as typed or with typos) and whether
/// every word of the query was indexed without typo correction.
pub(crate) struct CourseSearchResult<T> {
    pub(crate) page: Page<T>,
    pub(crate) has_all_words_match: bool,
    pub(crate) all_words_indexed: bool,
}

/// The page of courses that match `request`'s query, its filter by
/// `filters`, those that match every word first, each group best match
/// first unless it sorts them by `order`, with how
/// many match in all, plus extra fixed `(condition, value)` clauses applied
/// to the search plan, leaving out the courses `exclude_ids`. Each row is a
/// `T` read from `select`, the way the release allows.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request`'s order or filter isn't
/// valid for `order` and `filters`, or an error if SQLite fails.
pub(crate) async fn courses_where<T>(
    db: &Database,
    request: &CourseSearchRequest,
    select: &Select,
    order: &[(&str, &str)],
    filters: &[FilterField],
    extra: &[(&'static str, Value)],
    exclude_ids: &[String],
) -> Result<CourseSearchResult<T>>
where
    T: for<'r> FromRow<'r, SqliteRow> + Send + Unpin,
{
    let by_rowid = db.search_rowids().await?;
    let (select, id) = if by_rowid {
        (select.by_rowid, "grades.course_id")
    } else {
        (select.by_course_id, "course_search.course_id")
    };
    let vocabulary = db.vocabularies().get(db.pool(), COURSES.table).await?;
    let all_words_indexed = request.query.all_words_indexed(&vocabulary);
    if request.query.words.is_empty() {
        return Ok(CourseSearchResult {
            page: Page {
                items: Vec::new(),
                next_page_token: None,
                total_size: Some(0),
            },
            has_all_words_match: false,
            all_words_indexed: false,
        });
    }
    let matches = Match::new(&request.query, &vocabulary);
    let described = by_rowid && db.vocabularies().described();
    let (parts, every) = parts(&request.query, &matches, described);
    // A part's plan: its matches, filtered, sorted as asked or else by
    // relevance, which compares each match with the part's best.
    let part_plan = |part: Part| -> Result<Plan> {
        let mut plan = if request.list.is_ordered() {
            Plan::new(&request.list, order, filters, "", id)?
        } else {
            let (fields, order_by) = relevance(&request.query, &vocabulary, &matches, &part);
            let fields: Vec<(&str, &str)> = fields.iter().map(|(n, s)| (*n, s.as_str())).collect();
            Plan::new(&request.list, &fields, filters, &order_by, id)?
        };
        for (condition, value) in extra {
            plan = plan.and(condition, value.clone());
        }
        // Without a filter, the FTS5 table alone counts the matches, without
        // reading each one's course.
        let plan = if plan.has_conditions() {
            plan
        } else {
            plan.counting_from("SELECT 1 FROM course_search")
        };
        // Left out by the search table's own rowids where they're the grade
        // totals', so the count still reads only the FTS5 table.
        let plan = match (exclude_ids.is_empty(), by_rowid) {
            (true, _) => plan,
            (false, true) => plan.and(
                "course_search.rowid NOT IN (SELECT rowid FROM course_grades \
                 WHERE course_id IN (SELECT ids.value FROM JSON_EACH(?) AS ids))",
                Value::Text(ids_json(exclude_ids.iter().map(String::as_str))),
            ),
            (false, false) => plan.and(
                "course_search.course_id NOT IN (SELECT ids.value FROM JSON_EACH(?) AS ids)",
                Value::Text(ids_json(exclude_ids.iter().map(String::as_str))),
            ),
        };
        Ok(matching(plan.in_one_query(), part, every.as_deref()))
    };
    // The results are the parts' in order: courses that match every word
    // first, then every word with typos, then some words, then some with
    // typos, so a typo match never outranks an exact one. When sorted, each
    // part is sorted, so "comp sci 5" by number lists COMP SCI 5xx before
    // courses that only match "sci". Each part is counted, and read from
    // where the page starts in it until the page is full.
    //
    // The statements run at once, on their own connections, so a search
    // waits on its slowest statement rather than their sum: every part's
    // count, with the first part's rows, which start where the page does;
    // then the rows of the later parts the page reaches, which the counts
    // say where to start.
    let paging = request.list.paging();
    let every_word: Vec<bool> = parts.iter().map(Part::every_word).collect();
    let plans: Vec<Plan> = parts.into_iter().map(part_plan).collect::<Result<_>>()?;
    // The page's rows and one more, to tell whether there's a next page.
    let wanted = paging.limit + 1;
    let first = plans
        .first()
        .map(|plan| plan.clone().with_page(paging.offset, wanted - 1));
    // Boxed, as each joins four statements' futures, too large to nest.
    let (counts, mut items) = tokio::try_join!(
        Box::pin(counts(db, select, &plans)),
        Box::pin(rows::<T>(db, select, first.as_slice())),
    )?;
    let (mut total, mut reads) = (counts.first().copied().unwrap_or(0), Vec::new());
    let mut read = items.len();
    for (plan, &count) in plans.iter().zip(&counts).skip(1) {
        let start = paging.offset.saturating_sub(total);
        if read < wanted && start < count {
            // As many as the part has from `start`, up to what the page lacks.
            let take = (wanted - read).min(count - start);
            reads.push(plan.clone().with_page(start, take - 1));
            read += take;
        }
        total = total.saturating_add(count);
    }
    items.extend(Box::pin(rows::<T>(db, select, &reads)).await?);
    let has_all_words_match = counts
        .iter()
        .zip(&every_word)
        .any(|(&n, &all)| all && n > 0);
    Ok(CourseSearchResult {
        page: Page {
            total_size: Some(i64::try_from(total).unwrap_or(i64::MAX)),
            ..paging.page(items)
        },
        has_all_words_match,
        all_words_indexed,
    })
}

/// The order of a course search's matches within `part`, best first, as an
/// `order_by` of the fields it returns, each a name and its SQL, for a query
/// that joins the course as `course` and its grade totals as `grades`; the
/// description tier's are its own ([`description::relevance`]).
///
/// First how well a course matches the words: `exact_title`, titled as the
/// query ([`exact_title`]); then, in a tier that matches `every_word`,
/// `close_match`, a BM25 score at least [`CLOSE_MATCH`] of the best of
/// the part's FTS5 query's, unfiltered; or in a tier that matches
/// some words, `words_matched`, matching more of them, as typed or with
/// `typos` as the tier matches them ([`Match::each_word`]).
///
/// Then `recent_graded`, taught in the last
/// [`RECENT_YEARS`](super::queries::course_summaries::RECENT_YEARS), the
/// subject page's window, most A to F grades in them first ([`prepare`]);
/// and last `relevance`, BM25 weighted by all-time popularity. BM25 alone
/// ranks the shortest row first among courses that match alike, such as
/// every COMP SCI course for "comp sci", and all-time popularity lets a
/// course gone for decades outrank one taught today, so neither leads.
fn relevance(
    query: &Query,
    vocabulary: &Vocabulary,
    matches: &Match,
    part: &Part,
) -> (Vec<(&'static str, String)>, String) {
    let Part::Words {
        query: part,
        every_word,
        typos,
        ..
    } = part
    else {
        return description::relevance();
    };
    let table = COURSES.table;
    let bm25 = COURSES.bm25();
    // FTS5 queries are the query's letters and numbers in FTS5's quotes;
    // single quotes are doubled anyway.
    let (name, sql, lettered) = if *every_word {
        let part = part.replace('\'', "''");
        let best = format!(
            "SELECT {bm25} AS score FROM {table} WHERE {table} MATCH '{part}' \
             ORDER BY score LIMIT 1"
        );
        (
            "close_match",
            format!("({bm25} <= {CLOSE_MATCH} * ({best}))"),
            None,
        )
    } else {
        let each: Vec<(String, bool)> = matches
            .each_word(*typos)
            .iter()
            .zip(&query.words)
            .map(|(word, typed)| {
                let word = word.replace('\'', "''");
                let has_word = format!(
                    "({table}.rowid IN (SELECT rowid FROM {table} WHERE {table} MATCH '{word}'))"
                );
                (has_word, !is_number(typed))
            })
            .collect();
        let counted: Vec<&str> = each.iter().map(|(has_word, _)| has_word.as_str()).collect();
        // Among rows with as many words, one with a word that's not a number
        // first: "econ 101" ranks ECON 301, which has the subject, above
        // BIOLOGY 101, which has only the number.
        let lettered: Vec<&str> = each
            .iter()
            .filter(|(_, letters)| *letters)
            .map(|(has_word, _)| has_word.as_str())
            .collect();
        let lettered = if lettered.is_empty() {
            "0".to_owned()
        } else {
            format!("({})", lettered.join(" OR "))
        };
        (
            "words_matched",
            format!("({})", counted.join(" + ")),
            Some(("lettered", lettered)),
        )
    };
    let mut fields = vec![
        ("exact_title", exact_title(query, vocabulary)),
        (name, sql),
        ("recent_graded", RECENT_GRADED.to_owned()),
        ("relevance", COURSES.rank()),
    ];
    let tiebreak = match lettered {
        Some((lettered, sql)) => {
            fields.push((lettered, sql));
            format!(", {lettered} desc")
        }
        None => String::new(),
    };
    let order = format!("exact_title desc, {name} desc{tiebreak}, recent_graded desc, relevance");
    (fields, order)
}

/// A course's A to F grades in the last
/// [`RECENT_YEARS`](super::queries::course_summaries::RECENT_YEARS), NULL if
/// it wasn't taught in them ([`prepare`]), for a query that joins the course
/// as `course`.
const RECENT_GRADED: &str = "(SELECT recent.graded FROM temp.course_recent_graded AS recent \
     WHERE recent.course_id = course.course_id)";

/// SQL that is 1 when a course's title, the full title if it has one, is
/// `query`'s words, misspelled ones as [`Query::corrected`] corrects them,
/// and 0 otherwise, for a query that joins the course as `course`. Case,
/// spaces and [`TITLE_PUNCTUATION`] don't count, so "gender women bodies and
/// health" is GEN&WS 103's title, Gender, Women, Bodies, and Health. BM25
/// counts a row's length across every column, so without it a cross-listed
/// course's long subjects column pulls its title match down, and "machine
/// learning" ranks PHYSICS 361 Machine Learning in Physics above COMP SCI
/// 760 Machine Learning. It counts whenever the course was taught, so a
/// title names its course as a subject and number does.
fn exact_title(query: &Query, vocabulary: &Vocabulary) -> String {
    let words = query
        .corrected(vocabulary)
        .unwrap_or_else(|| query.words.join(" "));
    // Query words are only letters and numbers, so they're safe in an SQL
    // string, and LIKE patterns have no wildcards; quotes are doubled anyway.
    let first = words
        .split(' ')
        .next()
        .unwrap_or_default()
        .replace('\'', "''");
    let key: String = words
        .chars()
        .filter(|c| !TITLE_PUNCTUATION.contains(c))
        .collect::<String>()
        .replace('\'', "''");
    let title = "COALESCE(course.full_title, course.title, '')";
    let mut bare = format!("LOWER({title})");
    for c in TITLE_PUNCTUATION {
        let c = c.to_string().replace('\'', "''");
        bare = format!("REPLACE({bare}, '{c}', '')");
    }
    // A title starting with the first word, which LIKE finds cheaply and
    // case-insensitively, is the only kind worth stripping and comparing.
    format!("(CASE WHEN {title} LIKE '{first}%' AND {bare} = '{key}' THEN 1 ELSE 0 END)")
}

/// The course search `request`'s query with its typos corrected, as
/// [`Query::corrected`] corrects them, or `None` when it has none.
///
/// # Errors
///
/// Returns an error if SQLite fails reading the vocabulary.
pub async fn corrected_course_query(
    db: &Database,
    request: &CourseSearchRequest,
) -> Result<Option<String>> {
    let vocabulary = db.vocabularies().get(db.pool(), COURSES.table).await?;
    Ok(request.query.corrected(&vocabulary))
}

/// Each search table's [`Vocabulary`], built from its `fts5vocab` table
/// when its database opens or the first time a query needs it, and kept for
/// as long as its database.
/// With `described`, the release has course descriptions, whose words
/// in at least [`description::MIN_DESCRIPTIONS`] descriptions join the
/// course table's without a count: such a word, like "matlab", is a word,
/// not a typo of a title word, and no typo is corrected to it.
#[derive(Default)]
pub struct Vocabularies {
    tables: Mutex<HashMap<&'static str, Arc<Vocabulary>>>,
    described: bool,
}

impl Vocabularies {
    /// The vocabularies of a release, which has course descriptions if
    /// `described` ([`description::searchable`]).
    pub(crate) fn new(described: bool) -> Self {
        Self {
            described,
            ..Self::default()
        }
    }

    /// Whether the release has course descriptions to search.
    pub(crate) fn described(&self) -> bool {
        self.described
    }

    /// Builds every search table's vocabulary, so no query waits for one.
    ///
    /// # Errors
    ///
    /// Returns an error if SQLite fails or a vocabulary can't be built.
    pub async fn load(&self, pool: &SqlitePool) -> Result<()> {
        for index in INDEXES {
            self.get(pool, index.table).await?;
        }
        Ok(())
    }

    async fn get(&self, pool: &SqlitePool, table: &'static str) -> Result<Arc<Vocabulary>> {
        if let Some(vocabulary) = self.lock().get(table) {
            return Ok(Arc::clone(vocabulary));
        }
        // The table's name is one of the constants above, not input.
        let sql = if self.described && table == COURSES.table {
            // A word only descriptions have counts no rows: it's a word,
            // not a typo, but no title has it to correct a typo to. Only a
            // word in several descriptions, since one description's word is
            // as often a misspelling ("behaviour", "intoductory") that
            // should still be corrected.
            format!(
                "SELECT term, MAX(doc) FROM (SELECT term, doc FROM temp.{table}_vocabulary \
                 UNION ALL SELECT term, 0 FROM temp.{described}_vocabulary WHERE doc >= {min}) \
                 GROUP BY term",
                described = description::TABLE,
                min = description::MIN_DESCRIPTIONS,
            )
        } else {
            format!("SELECT term, doc FROM temp.{table}_vocabulary")
        };
        let words: Vec<(String, i64)> = sqlx::query_as(AssertSqlSafe(sql)).fetch_all(pool).await?;
        let words = words
            .into_iter()
            .map(|(word, rows)| (word, u64::try_from(rows).unwrap_or(0)))
            .collect();
        // Building takes milliseconds for the largest vocabulary, too long
        // to hold a runtime worker.
        // A subject's first word, such as "comp" of COMP SCI, is a code
        // students type whole. Search's own tests build a release with only
        // its tables.
        let has_subjects: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'subjects')",
        )
        .fetch_one(pool)
        .await?;
        let codes = if table == COURSES.table && has_subjects {
            let subjects: Vec<String> = sqlx::query_scalar("SELECT abbreviation FROM subjects")
                .fetch_all(pool)
                .await?;
            subjects
                .iter()
                .filter_map(|subject| query_words(subject).into_iter().next())
                .collect()
        } else {
            HashSet::new()
        };
        let vocabulary = spawn_blocking(move || Vocabulary::new(words)).await??;
        let vocabulary = Arc::new(vocabulary.with_codes(codes));
        self.lock().insert(table, Arc::clone(&vocabulary));
        Ok(vocabulary)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<&'static str, Arc<Vocabulary>>> {
        self.tables.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Prepares a connection for searching: an `fts5vocab` table of each search
/// table's words, for correcting typos, and `course_recent_graded`, each
/// course offered in the last
/// [`RECENT_YEARS`](super::queries::course_summaries::RECENT_YEARS) with its
/// A to F grades in them, which ranking reads for each match. Temporary
/// tables belong to their connection, so each new one needs this; the totals
/// take about 15 ms, where summing each match's terms in every search took
/// about as long as ranking them.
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
    // Read only for a release with descriptions; FTS5 looks for the table
    // when it's read, not here.
    sqlx::raw_sql(
        "CREATE VIRTUAL TABLE IF NOT EXISTS temp.course_description_search_vocabulary \
         USING fts5vocab(main, course_description_search, row)",
    )
    .execute(&mut *conn)
    .await?;
    sqlx::raw_sql(
        "DROP TABLE IF EXISTS temp.course_recent_graded; \
         CREATE TABLE temp.course_recent_graded \
         (course_id TEXT PRIMARY KEY, graded INTEGER NOT NULL) STRICT, WITHOUT ROWID",
    )
    .execute(&mut *conn)
    .await?;
    // A term's code is its academic year times 10 plus its season, as
    // `course_summaries` reads the window.
    sqlx::query(include_str!("search/recent_graded.sql"))
        .bind(10 * course_summaries::RECENT_YEARS)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The IDs that match every one of `query`'s words, then those that match
/// every word with typos, then, if `or_any`, those that match any of them,
/// then any with typos, without repeats, up to `limit` of them. Each tier
/// is read only while the ones before it found fewer than `limit`.
async fn search(
    db: &Database,
    index: &'static Index,
    query: &Query,
    or_any: bool,
    limit: usize,
) -> Result<Vec<String>> {
    if query.words.is_empty() {
        return Ok(Vec::new());
    }
    let vocabulary = db.vocabularies().get(db.pool(), index.table).await?;
    let matches = Match::new(query, &vocabulary);
    let mut found: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for tier in matches.tiers(or_any) {
        if found.len() >= limit {
            break;
        }
        for id in run(db.pool(), index, tier, limit).await? {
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
        table, id, grades, ..
    } = index;
    let rank = index.rank();
    let sql = format!(
        "SELECT {table}.{id} FROM {table} LEFT JOIN {grades} AS grades USING ({id}) \
         WHERE {table} MATCH ?1 ORDER BY {rank}, {table}.{id} LIMIT ?2"
    );
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let ids = sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(query)
        .bind(limit)
        .fetch_all(pool)
        .await?;
    Ok(ids)
}

/// How many rows each of `plans` matches, counted at once. A search has at
/// most four parts (`tiers::Match`), so a statement for each runs at once.
async fn counts(db: &Database, select: &'static str, plans: &[Plan]) -> Result<Vec<usize>> {
    async fn count(db: &Database, select: &'static str, plan: Option<&Plan>) -> Result<usize> {
        match plan {
            Some(plan) => Ok(usize::try_from(plan.count(db, select).await?).unwrap_or(usize::MAX)),
            None => Ok(0),
        }
    }
    let mut counts = Vec::with_capacity(plans.len());
    for chunk in plans.chunks(4) {
        let (a, b, c, d) = tokio::try_join!(
            count(db, select, chunk.first()),
            count(db, select, chunk.get(1)),
            count(db, select, chunk.get(2)),
            count(db, select, chunk.get(3)),
        )?;
        counts.extend([a, b, c, d].into_iter().take(chunk.len()));
    }
    Ok(counts)
}

/// Each of `plans`' rows, read at once, in order, as [`counts`] counts them.
async fn rows<T>(db: &Database, select: &'static str, plans: &[Plan]) -> Result<Vec<T>>
where
    T: for<'r> FromRow<'r, SqliteRow> + Send + Unpin,
{
    async fn read<T>(db: &Database, select: &'static str, plan: Option<&Plan>) -> Result<Vec<T>>
    where
        T: for<'r> FromRow<'r, SqliteRow> + Send + Unpin,
    {
        match plan {
            Some(plan) => plan.rows(db, select).await,
            None => Ok(Vec::new()),
        }
    }
    let mut rows = Vec::new();
    for chunk in plans.chunks(4) {
        let (a, b, c, d) = tokio::try_join!(
            read(db, select, chunk.first()),
            read(db, select, chunk.get(1)),
            read(db, select, chunk.get(2)),
            read(db, select, chunk.get(3)),
        )?;
        rows.extend([a, b, c, d].into_iter().flatten());
    }
    Ok(rows)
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

pub(crate) mod description;
mod parts;
#[cfg(test)]
mod ranking_suite;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod typo_suite;
