//! course-db's `SearchTest`, ported case by case.
//!
//! Each case indexes a few rows the way course-db's `SearchIndex` does, with
//! the same synonyms, so the queries rank exactly what course-db's build would
//! write for the same input.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use googletest::prelude::*;
use sqlx::{SqlitePool, sqlite::SqlitePoolOptions};
use tokio::runtime::Runtime;

use super::*;

/// `SearchTest`'s subjects: code, abbreviation and name.
const SUBJECTS: [(&str, &str, &str); 4] = [
    ("266", "COMP SCI", "COMPUTER SCIENCES"),
    ("320", "E C E", "ELECTRICAL AND COMPUTER ENGINEERING"),
    ("600", "MATH", "MATHEMATICS"),
    ("448", "HISTORY", "HISTORY"),
];

/// Groups of words that mean the same, as course-db's `Synonyms` has them.
struct Synonyms(HashMap<String, BTreeSet<String>>);

impl Synonyms {
    fn new(groups: &[&[&str]]) -> Self {
        let mut synonyms: HashMap<String, BTreeSet<String>> = HashMap::new();
        for group in groups {
            let group: Vec<String> = group.iter().map(|w| w.trim().to_lowercase()).collect();
            for word in &group {
                synonyms
                    .entry(word.clone())
                    .or_default()
                    .extend(group.iter().filter(|w| *w != word).cloned());
            }
        }
        Self(synonyms)
    }

    /// The synonyms of `text`'s words that aren't in it, space-separated.
    fn aliases(&self, text: &str) -> String {
        let words = words(text);
        let mut aliases: Vec<&str> = Vec::new();
        for word in &words {
            for synonym in self.0.get(word).into_iter().flatten() {
                if !words.contains(synonym) && !aliases.contains(&synonym.as_str()) {
                    aliases.push(synonym);
                }
            }
        }
        aliases.join(" ")
    }
}

/// A search index of `SearchTest`'s input: offerings, grades and instructors
/// in course-data's comma-separated rows.
#[derive(Default)]
struct Input {
    offerings: Vec<&'static str>,
    grades: Vec<&'static str>,
    instructors: Vec<&'static str>,
}

/// The index course-db would write for an [`Input`], and course titles by ID.
struct Search {
    /// Runs the searches, so the cases read as plain calls.
    runtime: Runtime,
    db: Database,
    titles: HashMap<String, String>,
    instructors: HashMap<String, String>,
}

impl Input {
    fn offerings(mut self, rows: &[&'static str]) -> Self {
        self.offerings.extend(rows);
        self
    }

    fn grades(mut self, rows: &[&'static str]) -> Self {
        self.grades.extend(rows);
        self
    }

    fn instructors(mut self, rows: &[&'static str]) -> Self {
        self.instructors.extend(rows);
        self
    }

    /// Writes the search tables as course-db's `SearchIndex` does, with
    /// `SearchTest`'s synonyms. Each offering is its own listing, so a course
    /// is a subject and number's offerings across terms, identified here by
    /// its subject and number.
    fn search(self) -> Search {
        let synonyms = Synonyms::new(&[&["ii", "2", "two"], &["intro", "introduction"]]);
        let nicknames = Synonyms::new(&[&["James", "Jim"], &["Gary", "Gar"]]);
        let (runtime, pool) = empty_index();
        let execute = |sql: &'static str, values: &[&str]| {
            let mut query = sqlx::query(sql);
            for value in values {
                query = query.bind(value.to_owned());
            }
            runtime.block_on(query.execute(&pool)).unwrap();
        };
        // Each course's latest title, the words of its subjects, and its titles.
        let subjects: HashMap<_, _> = SUBJECTS.iter().map(|&(c, a, n)| (c, (a, n))).collect();
        let mut courses: BTreeMap<String, (i64, String, BTreeSet<String>, BTreeSet<String>)> =
            BTreeMap::new();
        for row in &self.offerings {
            let fields: Vec<&str> = row.split(',').collect();
            let (term, subject, number, title) = (fields[0], fields[1], fields[2], fields[4]);
            let term: i64 = term.parse().unwrap();
            let id = format!("{subject}-{number}");
            let course = courses.entry(id).or_default();
            if term >= course.0 && !title.is_empty() {
                course.0 = term;
                course.1 = title.to_owned();
            }
            let (abbreviation, name) = subjects[subject];
            course.2.extend(subject_words(abbreviation, name));
            course.3.insert(title.to_owned());
        }
        let mut titles = HashMap::new();
        for (id, (_, title, subject_words, course_titles)) in &courses {
            let number = id.split('-').nth(1).unwrap();
            let subject_text = distinct_words(subject_words);
            let title_text = distinct_words(course_titles);
            let aliases = synonyms.aliases(&format!("{subject_text} {title_text}"));
            execute(
                "INSERT INTO course_search VALUES (?1, ?2, ?3, ?4, ?5)",
                &[id, number, &subject_text, &title_text, &aliases],
            );
            titles.insert(id.clone(), title.clone());
        }
        for &(code, abbreviation, name) in &SUBJECTS {
            execute(
                "INSERT INTO subject_search VALUES (?1, ?2, ?3, ?4)",
                &[
                    code,
                    &format!("{abbreviation} {}", compact(abbreviation)),
                    name,
                    &format!("{} {}", synonyms.aliases(name), initials(name)),
                ],
            );
        }
        let mut instructors = HashMap::new();
        for row in &self.instructors {
            let (id, name) = row.split_once(',').unwrap();
            execute(
                "INSERT INTO instructor_search VALUES (?1, ?2, ?3)",
                &[id, name, &nicknames.aliases(name)],
            );
            instructors.insert(id.to_owned(), name.to_owned());
        }
        for row in &self.grades {
            let fields: Vec<&str> = row.split(',').collect();
            let graded: i64 = fields[4..].iter().map(|f| f.parse::<i64>().unwrap()).sum();
            execute(
                "INSERT INTO course_grades VALUES (?1, CAST(?2 AS INTEGER))",
                &[&format!("{}-{}", fields[1], fields[2]), &graded.to_string()],
            );
        }

        runtime
            .block_on(async {
                let mut connection = pool.acquire().await?;
                prepare(&mut connection).await
            })
            .unwrap();
        Search {
            runtime,
            db: Database::with_pool("search.sqlite".into(), "v", pool),
            titles,
            instructors,
        }
    }
}

/// A runtime to search with, and an in-memory database with empty search
/// tables and grade totals.
fn empty_index() -> (Runtime, SqlitePool) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // One connection that's never closed, since an in-memory database
    // is gone with it.
    let pool = runtime
        .block_on(
            SqlitePoolOptions::new()
                .max_connections(1)
                .idle_timeout(None)
                .max_lifetime(None)
                .connect("sqlite::memory:"),
        )
        .unwrap();
    let schema = sqlx::raw_sql(
        "CREATE VIRTUAL TABLE course_search USING fts5(course_id UNINDEXED, number, subjects, \
           titles, aliases, tokenize = 'unicode61 remove_diacritics 2');
         CREATE VIRTUAL TABLE subject_search USING fts5(subject_code UNINDEXED, abbreviation, \
           name, aliases, tokenize = 'unicode61 remove_diacritics 2');
         CREATE VIRTUAL TABLE instructor_search USING fts5(instructor_id UNINDEXED, name, \
           aliases, tokenize = 'unicode61 remove_diacritics 2');
         CREATE TABLE course_grades (course_id TEXT, graded);
         CREATE TABLE subject_grades (subject_code TEXT, graded);
         CREATE TABLE instructor_grades (instructor_id TEXT, graded);
         CREATE TABLE course_offerings (term_code INTEGER);
         CREATE TABLE grades (term_code INTEGER);
         CREATE TABLE mv_course_terms (course_id TEXT, term_code INTEGER, a_count INTEGER, \
           ab_count INTEGER, b_count INTEGER, bc_count INTEGER, c_count INTEGER, \
           d_count INTEGER, f_count INTEGER);",
    );
    runtime.block_on(schema.execute(&pool)).unwrap();
    (runtime, pool)
}

/// The words a subject is searched by: its abbreviation, also without spaces
/// ("COMP SCI" and "COMPSCI"), its name, and its name's initials ("cs").
fn subject_words(abbreviation: &str, name: &str) -> Vec<String> {
    [
        abbreviation.to_owned(),
        compact(abbreviation),
        name.to_owned(),
        initials(name),
    ]
    .into_iter()
    .filter(|w| !w.trim().is_empty())
    .collect()
}

fn distinct_words<'a>(texts: impl IntoIterator<Item = &'a String>) -> String {
    let mut distinct: Vec<String> = Vec::new();
    for word in texts.into_iter().flat_map(|t| words(t)) {
        if !distinct.contains(&word) {
            distinct.push(word);
        }
    }
    distinct.join(" ")
}

fn compact(abbreviation: &str) -> String {
    if abbreviation.contains(' ') {
        abbreviation
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect()
    } else {
        String::new()
    }
}

fn initials(name: &str) -> String {
    words(name)
        .iter()
        .filter(|w| *w != "and" && *w != "of")
        .filter_map(|w| w.chars().next())
        .collect()
}

/// `query`, which the case's queries all are.
/// Courses that match `query`, as the ranking tests search them: their IDs,
/// best first.
async fn courses(db: &Database, query: &Query, limit: usize) -> crate::data::Result<Vec<String>> {
    search(db, &COURSES, query, true, limit).await
}

fn query(query: &str) -> Query {
    Query::parse(query).unwrap()
}

impl Search {
    fn courses(&self, text: &str) -> Vec<String> {
        self.runtime
            .block_on(courses(&self.db, &query(text), 10))
            .unwrap()
    }

    fn course_titles(&self, query: &str) -> Vec<String> {
        self.courses(query)
            .iter()
            .map(|id| self.titles[id].clone())
            .collect()
    }

    fn subjects(&self, text: &str) -> Vec<String> {
        self.runtime
            .block_on(subjects(&self.db, &query(text), 10))
            .unwrap()
    }

    fn instructor_names(&self, text: &str) -> Vec<String> {
        self.runtime
            .block_on(instructors(&self.db, &query(text), 10))
            .unwrap()
            .iter()
            .map(|id| self.instructors[id].clone())
            .collect()
    }
}

fn sorted(mut items: Vec<String>) -> Vec<String> {
    items.sort();
    items
}

#[test]
fn finds_a_course_by_its_subjects_initials_and_number() {
    let search = Input::default()
        .offerings(&[
            "1222,266,300,1,Programming II,266-300,",
            "1222,448,300,1,History at Work,448-300,",
            "1222,266,400,1,Programming III,266-400,",
        ])
        .search();

    assert_eq!(search.course_titles("cs 300")[0], "Programming II");
}

#[test]
fn splits_a_word_from_the_number_its_attached_to() {
    let search = Input::default()
        .offerings(&[
            "1222,600,340,1,Linear Algebra,600-340,",
            "1222,448,340,1,Rome,448-340,",
        ])
        .search();

    assert_eq!(search.course_titles("math340")[0], "Linear Algebra");
}

#[test]
fn finds_a_subjects_abbreviation_without_its_spaces() {
    let search = Input::default()
        .offerings(&["1222,320,252,1,Intro to Computer Engineering,320-252,"])
        .search();

    assert_eq!(
        search.course_titles("ece"),
        ["Intro to Computer Engineering"]
    );
}

#[test]
fn finds_titles_by_the_start_of_their_words_whole_words_first() {
    let search = Input::default()
        .offerings(&[
            "1222,600,221,1,Calculus,600-221,",
            "1222,600,222,1,Calc Lab,600-222,",
        ])
        .search();

    assert_eq!(search.course_titles("calc"), ["Calc Lab", "Calculus"]);
}

#[test]
fn finds_titles_by_their_synonyms_ranking_the_words_themselves_higher() {
    let search = Input::default()
        .offerings(&[
            "1222,600,222,1,Calculus II,600-222,",
            "1222,600,223,1,Calculus 2,600-223,",
            "1222,600,221,1,Calculus 1,600-221,",
        ])
        .search();

    assert_eq!(
        search.course_titles("calculus 2"),
        ["Calculus 2", "Calculus II", "Calculus 1"]
    );
}

#[test]
fn counts_a_word_once_however_many_of_a_courses_titles_have_it() {
    let search = Input::default()
        .offerings(&[
            "1222,600,211,1,Calculus,600-211,",
            "1224,600,211,1,Survey of Calculus,600-211,",
            "1232,600,211,1,Survey of Calculus 1,600-211,",
            "1222,600,222,1,Calculus II,600-222,",
        ])
        .search();

    assert_eq!(search.course_titles("calculus ii")[0], "Calculus II");
}

#[test]
fn ranks_courses_that_more_students_took_higher_among_equal_matches() {
    let search = Input::default()
        .offerings(&[
            "1222,448,101,1,World History,448-101,",
            "1222,448,102,1,World History,448-102,",
        ])
        .grades(&["1222,448,102,001,10,0,0,0,0,0,0"])
        .search();

    assert_eq!(search.courses("world history")[0], "448-102");
}

#[test]
fn ranks_courses_that_match_every_word_first() {
    let search = Input::default()
        .offerings(&[
            "1222,600,112,1,College Algebra,600-112,",
            "1222,600,222,1,Calculus 2,600-222,",
            "1222,448,222,1,History of Art,448-222,",
            "1222,266,577,1,Algorithms,266-577,",
            "1222,266,300,1,Programming II,266-300,",
            "1222,448,577,1,Rome,448-577,",
        ])
        .grades(&[
            "1222,600,112,001,9000,0,0,0,0,0,0",
            "1222,266,300,001,9000,0,0,0,0,0,0",
        ])
        .search();

    assert_eq!(
        search.courses("math 222"),
        ["600-222", "600-112", "448-222"]
    );
    assert_eq!(search.courses("cs 577")[0], "266-577");
    assert_eq!(search.courses("comp sci 577")[0], "266-577");
    assert_eq!(sorted(search.courses("222")), ["448-222", "600-222"]);
}

#[test]
fn matches_a_half_typed_last_word_as_a_prefix() {
    let search = Input::default()
        .offerings(&[
            "1222,266,577,1,Algorithms,266-577,",
            "1222,266,571,1,Security,266-571,",
            "1222,266,300,1,Programming II,266-300,",
            "1222,600,222,1,Calculus 2,600-222,",
            "1222,600,340,1,Linear Algebra,600-340,",
            "1222,448,575,1,Rome,448-575,",
            "1222,448,201,1,Ma Rainey,448-201,",
        ])
        .search();

    // "sc" is half of "sci", not Computer Sciences' initials "cs".
    assert_eq!(
        sorted(search.courses("comp sc")),
        ["266-300", "266-571", "266-577"]
    );
    // COMP SCI's 57x courses first.
    let found = search.courses("comp sci 57");
    assert_eq!(sorted(found[..2].to_vec()), ["266-571", "266-577"]);
    // "2" is the start of a number; "ma", not last, is a whole word. The
    // course with both comes first, then those that match either as a whole
    // word: a half-typed word only narrows the other words' matches.
    let found = search.courses("ma 2");
    assert_eq!(found[0], "448-201");
    assert_eq!(sorted(found[1..].to_vec()), ["266-300", "600-222"]);
    // A short word that isn't last is still a whole word.
    assert_eq!(search.courses("cs 577")[0], "266-577");
}

#[test]
fn matches_typos() {
    let search = Input::default()
        .offerings(&["1222,600,221,1,Calculus,600-221,"])
        .search();

    assert_eq!(search.course_titles("calculs"), ["Calculus"]);
}

#[test]
fn ranks_typo_matches_after_exact_ones() {
    let search = Input::default()
        .offerings(&[
            "1222,448,100,1,Topics,448-100,",
            "1222,448,101,1,Topics,448-101,",
            "1222,448,102,1,Topics,448-102,",
            "1222,448,103,1,Topics,448-103,",
            "1222,448,104,1,Topics,448-104,",
            "1222,448,200,1,Tropics,448-200,",
        ])
        .search();

    let found = search.course_titles("topics");
    assert_eq!(found.len(), 6);
    assert_eq!(found[5], "Tropics");
    assert_eq!(search.course_titles("tropic"), ["Tropics"]);
}

#[test]
fn finds_a_course_with_a_typo_in_one_of_its_words() {
    let search = Input::default()
        .offerings(&[
            "1222,448,100,1,Experiencing Theatre,448-100,",
            "1222,448,120,1,Theatre and Drama,448-120,",
            "1222,600,100,1,Calculus,600-100,",
            "1222,266,100,1,Topics,266-100,",
        ])
        .grades(&["1222,600,100,001,9000,0,0,0,0,0,0"])
        .search();

    // The misspelled word ranks as the word it's closest to: the course
    // with both words first, then the others as for the word.
    let exact = search.courses("theatre 100");
    assert_eq!(exact[0], "448-100");
    assert_eq!(exact.len(), 4);
    assert_eq!(search.courses("theatrre 100"), exact);
    assert_eq!(search.courses("histroy 100")[0], "448-100");
    assert_eq!(search.course_titles("calclus"), ["Calculus"]);
}

#[test]
fn says_what_it_corrected_a_query_to() {
    let search = Input::default()
        .offerings(&["1222,448,100,1,Experiencing Theatre,448-100,"])
        .search();
    let corrected = |query: &str| {
        search.runtime.block_on(async {
            let vocabulary = search
                .db
                .vocabularies()
                .get(search.db.pool(), COURSES.table)
                .await
                .unwrap();
            Query::parse(query).unwrap().corrected(&vocabulary)
        })
    };

    assert_eq!(corrected("theatrre 100"), Some("theatre 100".to_owned()));
    // Words that match, as words or prefixes, and numbers stay as typed.
    assert_eq!(corrected("theatre 100"), None);
    assert_eq!(corrected("experienc theat"), None);
    assert_eq!(corrected("theatre 101"), None);
}

#[test]
fn finds_an_instructor_with_a_typo_in_their_name() {
    let search = Input::default()
        .instructors(&["1,JAMES JOHNSON", "2,JAMES JONES"])
        .search();

    assert_eq!(search.instructor_names("jonhson"), ["JAMES JOHNSON"]);
    assert_eq!(search.instructor_names("james jonhson"), ["JAMES JOHNSON"]);
}

#[test]
fn finds_nothing_for_a_query_without_words() {
    let search = Input::default()
        .offerings(&["1222,600,221,1,Calculus,600-221,"])
        .search();

    assert_eq!(search.courses(" &! ").len(), 0);
}

#[test]
fn finds_instructors_by_all_of_a_querys_words_and_their_nicknames() {
    let search = Input::default()
        .instructors(&["1,JAMES SMITH", "2,JAMES BROWN", "3,GARY DAHL"])
        .search();

    assert_eq!(search.instructor_names("jim smith"), ["JAMES SMITH"]);
    assert_eq!(search.instructor_names("gery dahl"), ["GARY DAHL"]);
}

#[test]
fn finds_subjects_by_abbreviation_name_or_initials() {
    let search = Input::default()
        .offerings(&["1222,266,300,1,Programming II,266-300,"])
        .search();

    assert_eq!(search.subjects("comp sci"), ["266"]);
    assert_eq!(search.subjects("compsci"), ["266"]);
    assert_eq!(sorted(search.subjects("computer")), ["266", "320"]);
    assert_eq!(search.subjects("cs"), ["266"]);
}

#[test]
fn writes_the_synonyms_a_texts_words_have_and_it_lacks() {
    let synonyms = Synonyms::new(&[&["ii", " 2", " two"], &["ii", "second"]]);

    assert_eq!(synonyms.aliases("Calculus II"), "2 second two");
    assert_eq!(synonyms.aliases("Calculus II, 2"), "second two");
}

#[test]
fn splits_query_words_like_course_dbs_tokenizer() {
    assert_eq!(query_words("MATH340"), ["math", "340"]);
    assert_eq!(query_words("comp-sci 300a"), ["comp", "sci", "300", "a"]);
    assert_eq!(query_words("Café 2B"), ["café", "2", "b"]);
    assert_eq!(query_words(" &! ").len(), 0);
}

#[tokio::test]
async fn searches_the_fixture() {
    let db = crate::data::testing::database().await;
    let courses = courses(&db, &query("cs 300"), 10).await.unwrap();
    let subjects = subjects(&db, &query("math"), 10).await.unwrap();
    let instructors = instructors(&db, &query("zzzzzz"), 10).await.unwrap();
    assert_eq!(courses[0], "07eabcce-fdab-3781-99ca-7dc2dc3544ae");
    assert_eq!(subjects, ["600"]);
    assert_eq!(instructors.len(), 0);
}

#[gtest]
#[tokio::test]
async fn ranks_a_course_search_as_the_ranking_tests_do() {
    // The site's course search runs in its own SQL, to filter and count, so
    // it must find what the search these tests check finds. It orders a
    // tier's matches by more than BM25 (`relevance`), which
    // `services::search_page::ranking_tests` checks.
    let db = crate::data::testing::database().await;
    for text in ["cs 300", "math", "intro", "calculus 2", "programing"] {
        let request = CourseSearchRequest::parse(text, 0, "", 0, "", "").unwrap();
        let page = crate::data::queries::courses::search(&db, &request)
            .await
            .unwrap();
        let mut found: Vec<String> = page.items.into_iter().map(|c| c.id).collect();
        let mut ranked = courses(&db, &query(text), 20).await.unwrap();
        found.sort();
        ranked.sort();
        expect_that!(found, eq(&ranked), "{text}");
        expect_that!(
            page.total_size,
            some(eq(i64::try_from(ranked.len()).unwrap())),
            "{text}"
        );
    }
}

#[tokio::test]
async fn finds_a_course_by_its_full_title_or_its_report_title() {
    // COMP SCI 540's report title is "Intro-Artificl Intelligence" and its
    // full title "Introduction to Artificial Intelligence".
    const CS_540: &str = "9c6bf9c7-02b9-3540-af32-ca0fce138f07";
    let db = crate::data::testing::database().await;
    for text in ["artificial intelligence", "artificl intelligence"] {
        let found = courses(&db, &query(text), 10).await.unwrap();
        assert_eq!(found.first().map(String::as_str), Some(CS_540), "{text}");
    }
}

#[tokio::test]
async fn pages_results() {
    let db = crate::data::testing::database().await;
    let search = async |page_size, page_token: &str| {
        let request = SearchRequest::parse("math", page_size, page_token, 0).unwrap();
        page(&request, async |q, n| courses(&db, q, n).await)
            .await
            .unwrap()
    };
    let all = search(0, "").await;
    assert_eq!(all.items.len(), 3);
    assert_eq!(all.next_page_token, None);

    let first = search(2, "").await;
    assert_eq!(first.items, all.items[..2]);
    let token = first.next_page_token.unwrap();
    let second = search(2, &token).await;
    assert_eq!(second.items, all.items[2..]);
    assert_eq!(second.next_page_token, None);

    let skip = SearchRequest::parse("math", 1, "", 2).unwrap();
    let skipped = page(&skip, async |q, n| courses(&db, q, n).await)
        .await
        .unwrap();
    assert_eq!(skipped.items, all.items[2..]);
    assert_eq!(skipped.next_page_token, None);

    for (query, page_token, message) in [
        ("math", "x", "page_token isn't a token this API returned."),
        (" ", "", "query is required."),
    ] {
        let error = SearchRequest::parse(query, 0, page_token, 0).unwrap_err();
        assert!(
            matches!(&error, crate::data::Error::InvalidArgument(m) if m == message),
            "{error}"
        );
    }
}

#[gtest]
fn limits_queries() {
    let message = |text: &str| match Query::parse(text) {
        Err(crate::data::Error::InvalidArgument(message)) => message,
        other => panic!("{text}: expected INVALID_ARGUMENT, got {other:?}"),
    };
    let longest = "a".repeat(MAX_QUERY_BYTES);
    expect_that!(Query::parse(&longest), ok(anything()));
    expect_that!(
        message(&format!("{longest}a")),
        eq("query can be at most 200 bytes.")
    );
    let ten = "one two three four five six seven eight nine ten";
    expect_that!(Query::parse(ten), ok(anything()));
    expect_that!(
        message(&format!("{ten} eleven")),
        eq("query can have at most 10 different words.")
    );
}

#[gtest]
fn keeps_a_search_box_s_first_ten_words() {
    let ten = "one two three four five six seven eight nine ten";
    expect_that!(
        Query::parse_start(&format!("{ten} two eleven one")).unwrap(),
        eq(&Query::parse(ten).unwrap())
    );
    expect_that!(
        Query::parse_start("calc 2").unwrap(),
        eq(&Query::parse("calc 2").unwrap())
    );
    expect_that!(Query::parse_start(" "), err(anything()));
}

#[gtest]
fn merges_repeated_words() {
    let repeated = Query::parse("Calc calc CALC 2 calc2").unwrap();
    expect_that!(
        repeated,
        eq(&Query {
            words: vec!["calc".to_owned(), "2".to_owned()],
            last: 1,
        })
    );
    // So a long repeated query is one word, not twenty.
    let many = "math ".repeat(20);
    expect_that!(
        Query::parse(&many),
        ok(eq(&Query {
            words: vec!["math".to_owned()],
            last: 0,
        }))
    );
}

#[gtest]
#[tokio::test]
async fn rejects_another_querys_page_token() {
    let db = crate::data::testing::database().await;
    let request = SearchRequest::parse("math", 1, "", 0).unwrap();
    let first = page(&request, async |q, n| courses(&db, q, n).await)
        .await
        .unwrap();
    let token = first.next_page_token.unwrap();
    expect_that!(SearchRequest::parse("math", 1, &token, 0), ok(anything()));
    let error = SearchRequest::parse("history", 1, &token, 0).unwrap_err();
    expect_that!(
        error.to_string(),
        contains_substring("page_token is for a request with other fields")
    );
}

#[test]
fn caches_vocabularies() {
    let search = Input::default()
        .offerings(&["1222,600,221,1,Calculus,600-221,"])
        .search();
    assert_eq!(search.course_titles("calculs"), ["Calculus"]);
    assert_eq!(search.course_titles("calculsu"), ["Calculus"]);
    assert_eq!(search.db.vocabularies().lock().len(), 1);
}

#[tokio::test]
async fn has_sqls_math_functions() {
    // Search ranks with `ln`, which SQLite has only when it's compiled in.
    let db = crate::data::testing::database().await;
    let e = sqlx::query_scalar!(r#"SELECT LN(2.718281828459045) AS "e!: f64""#)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert!((e - 1.0).abs() < 1e-9);
}

#[gtest]
#[tokio::test]
async fn joins_a_releases_matches_by_rowid() {
    // course-db builds `course_search` and `course_grades` in the same
    // order, so searches skip reading each match's course ID to rank it.
    let db = crate::data::testing::database().await;
    expect_that!(db.search_rowids().await, ok(eq(&true)));
}

#[test]
fn joins_by_course_id_when_rowids_differ() {
    // These tests' databases number `course_grades` in another order, so
    // they search the way any release can, and find the same.
    let search = Input::default()
        .offerings(&[
            "1222,600,221,1,Calculus,600-221,",
            "1222,600,222,1,Calculus 2,600-222,",
        ])
        .search();
    let joins_by_rowid = search.runtime.block_on(search.db.search_rowids());
    assert!(!joins_by_rowid.unwrap());
    assert_eq!(
        search.course_titles("calculus 2"),
        ["Calculus 2", "Calculus"]
    );
}
