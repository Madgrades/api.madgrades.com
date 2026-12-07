//! course-db's `SearchTest`, ported case by case.
//!
//! Each case indexes a few rows the way course-db's `SearchIndex` does, with
//! the same synonyms, so the queries rank exactly what course-db's build would
//! write for the same input.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusqlite::{Connection, params};

use super::*;
use crate::data::Reader;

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
    conn: Connection,
    vocabularies: Vocabularies,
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
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE VIRTUAL TABLE course_search USING fts5(course_id UNINDEXED, number, subjects, \
               titles, aliases, tokenize = 'unicode61 remove_diacritics 2');
             CREATE VIRTUAL TABLE subject_search USING fts5(subject_code UNINDEXED, abbreviation, \
               name, aliases, tokenize = 'unicode61 remove_diacritics 2');
             CREATE VIRTUAL TABLE instructor_search USING fts5(instructor_id UNINDEXED, name, \
               aliases, tokenize = 'unicode61 remove_diacritics 2');
             CREATE TABLE course_grades (course_id TEXT, graded);
             CREATE TABLE subject_grades (subject_code TEXT, graded);
             CREATE TABLE instructor_grades (instructor_id TEXT, graded);",
        )
        .unwrap();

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
            conn.execute(
                "INSERT INTO course_search VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, number, subject_text, title_text, aliases],
            )
            .unwrap();
            titles.insert(id.clone(), title.clone());
        }
        for &(code, abbreviation, name) in &SUBJECTS {
            conn.execute(
                "INSERT INTO subject_search VALUES (?1, ?2, ?3, ?4)",
                params![
                    code,
                    format!("{abbreviation} {}", compact(abbreviation)),
                    name,
                    format!("{} {}", synonyms.aliases(name), initials(name)),
                ],
            )
            .unwrap();
        }
        let mut instructors = HashMap::new();
        for row in &self.instructors {
            let (id, name) = row.split_once(',').unwrap();
            conn.execute(
                "INSERT INTO instructor_search VALUES (?1, ?2, ?3)",
                params![id, name, nicknames.aliases(name)],
            )
            .unwrap();
            instructors.insert(id.to_owned(), name.to_owned());
        }
        for row in &self.grades {
            let fields: Vec<&str> = row.split(',').collect();
            let graded: i64 = fields[4..].iter().map(|f| f.parse::<i64>().unwrap()).sum();
            conn.execute(
                "INSERT INTO course_grades VALUES (?1, ?2)",
                params![format!("{}-{}", fields[1], fields[2]), graded],
            )
            .unwrap();
        }

        prepare(&conn).unwrap();
        Search {
            conn,
            vocabularies: Vocabularies::default(),
            titles,
            instructors,
        }
    }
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

impl Search {
    fn reader(&self) -> Reader<'_> {
        Reader::new(&self.conn, &self.vocabularies)
    }

    fn courses(&self, query: &str) -> Vec<String> {
        courses(&self.reader(), query, 10).unwrap()
    }

    fn course_titles(&self, query: &str) -> Vec<String> {
        self.courses(query)
            .iter()
            .map(|id| self.titles[id].clone())
            .collect()
    }

    fn subjects(&self, query: &str) -> Vec<String> {
        subjects(&self.reader(), query, 10).unwrap()
    }

    fn instructor_names(&self, query: &str) -> Vec<String> {
        instructors(&self.reader(), query, 10)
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
fn corrects_typos_when_a_query_finds_few_results() {
    let search = Input::default()
        .offerings(&["1222,600,221,1,Calculus,600-221,"])
        .search();

    assert_eq!(search.course_titles("calculs"), ["Calculus"]);
}

#[test]
fn doesnt_correct_typos_when_a_query_finds_enough_results() {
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

    assert!(
        !search
            .course_titles("topics")
            .contains(&"Tropics".to_owned())
    );
    assert_eq!(search.course_titles("tropic"), ["Tropics"]);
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
fn tells_words_one_typo_apart() {
    assert!(one_typo_apart("calculs", "calculus"));
    assert!(one_typo_apart("calculuss", "calculus"));
    assert!(one_typo_apart("calcalus", "calculus"));
    assert!(one_typo_apart("calcluus", "calculus"));
    assert!(!one_typo_apart("calculus", "calculus"));
    assert!(!one_typo_apart("calcls", "calculus"));
    assert!(!one_typo_apart("cslculis", "calculus"));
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

#[test]
fn searches_the_fixture() {
    let db = crate::data::testing::database();
    let (courses, subjects, instructors) = db
        .read_blocking(|r| {
            Ok((
                courses(r, "cs 300", 10)?,
                subjects(r, "math", 10)?,
                instructors(r, "zzzzzz", 10)?,
            ))
        })
        .unwrap();
    assert_eq!(courses[0], "07eabcce-fdab-3781-99ca-7dc2dc3544ae");
    assert_eq!(subjects, ["600"]);
    assert_eq!(instructors.len(), 0);
}

#[test]
fn pages_results() {
    let db = crate::data::testing::database();
    let search = |page_size, page_token: &str| {
        let request = SearchRequest {
            query: "math".into(),
            page_size,
            page_token: page_token.into(),
        };
        db.read_blocking(|r| page(&request, |q, n| courses(r, q, n)))
            .unwrap()
    };
    let all = search(0, "");
    assert_eq!(all.items.len(), 3);
    assert_eq!(all.next_page_token, None);

    let first = search(2, "");
    assert_eq!(first.items, all.items[..2]);
    let token = first.next_page_token.unwrap();
    let second = search(2, &token);
    assert_eq!(second.items, all.items[2..]);
    assert_eq!(second.next_page_token, None);

    let bad = SearchRequest {
        page_token: "x".into(),
        ..SearchRequest::default()
    };
    let error = db
        .read_blocking(|r| page(&bad, |q, n| courses(r, q, n)))
        .unwrap_err();
    assert!(matches!(error, crate::data::Error::InvalidArgument(_)));
}

#[test]
fn caches_vocabularies() {
    let search = Input::default()
        .offerings(&["1222,600,221,1,Calculus,600-221,"])
        .search();
    assert_eq!(search.course_titles("calculs"), ["Calculus"]);
    assert_eq!(search.course_titles("calculsu"), ["Calculus"]);
    assert_eq!(search.vocabularies.lock().len(), 1);
}

#[test]
fn takes_the_log_of_positive_numbers_only() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE VIRTUAL TABLE course_search USING fts5(a);
         CREATE VIRTUAL TABLE subject_search USING fts5(a);
         CREATE VIRTUAL TABLE instructor_search USING fts5(a);",
    )
    .unwrap();
    prepare(&conn).unwrap();
    let (e, zero): (f64, Option<f64>) = conn
        .query_row("SELECT ln(2.718281828459045), ln(0)", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert!((e - 1.0).abs() < 1e-9);
    assert_eq!(zero, None);
}
