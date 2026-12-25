//! The typo suite: madgrades.com's home search examples
//! (`tests/fixtures/search-examples.csv`, copied from the site's
//! `search-examples.ts`, plus searches that once ranked badly), each with generated one-letter typos, and the ways
//! students abbreviate subjects, searched on a real course-db release. Each
//! search's course must be in its top 3. The file's searches for a program
//! (its `program` column) must find that program first, leading the
//! courses when its `leads` column says so. The fixture is too small for
//! them, so it's ignored unless asked for; CI's Budget job runs it on the
//! latest release, as it times the methods.

use std::time::Instant;

use crate::data::{
    Database,
    queries::courses,
    search::{CourseSearchRequest, Query},
};

/// A search and the course it must find: its number and title as the API
/// has them.
struct Case {
    query: String,
    number: String,
    title: String,
}

/// The least share of the typo cases whose course is in the top 3.
const MIN_PASS_RATE: f64 = 0.9;

/// How a typo changes a word.
#[derive(Clone, Copy, Debug)]
enum Typo {
    Missing,
    Doubled,
    Swapped,
    Wrong,
}

/// A letter a key away on a QWERTY keyboard, as a mistyped letter is.
fn neighbor(c: char) -> char {
    const ROWS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
    for row in ROWS {
        if let Some(i) = row.find(c) {
            let next = if i + 1 < row.len() { i + 1 } else { i - 1 };
            return char::from(row.as_bytes()[next]);
        }
    }
    c
}

/// `word` with `typo` in its middle.
fn with_typo(word: &str, typo: Typo) -> String {
    let mut letters: Vec<char> = word.chars().collect();
    let i = letters.len() / 2;
    match typo {
        Typo::Missing => {
            letters.remove(i);
        }
        Typo::Doubled => letters.insert(i, letters[i]),
        Typo::Swapped => letters.swap(i - 1, i),
        Typo::Wrong => letters[i] = neighbor(letters[i].to_ascii_lowercase()),
    }
    letters.into_iter().collect()
}

/// A search and the program it must find first, by key, and whether the
/// programs lead.
struct ProgramCase {
    query: String,
    program: String,
    leads: bool,
}

/// The file's rows: the examples, as the site has them, which name a
/// course, and the searches for a program.
fn rows() -> (Vec<Case>, Vec<ProgramCase>) {
    let mut reader = csv::Reader::from_path(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/search-examples.csv"
    ))
    .unwrap();
    let (mut examples, mut programs) = (Vec::new(), Vec::new());
    for record in reader.records() {
        let record = record.unwrap();
        if record[3].is_empty() {
            examples.push(Case {
                query: record[0].to_owned(),
                number: record[1].to_owned(),
                title: record[2].to_owned(),
            });
        } else {
            programs.push(ProgramCase {
                query: record[0].to_owned(),
                program: record[3].to_owned(),
                leads: &record[4] == "true",
            });
        }
    }
    (examples, programs)
}

/// The program searches whose program isn't first, or that lead when they
/// shouldn't or don't when they should, each printed.
async fn program_misses(db: &Database) -> usize {
    let programs = db.programs().await.unwrap();
    let mut misses = 0;
    for case in rows().1 {
        let found = programs.search(&Query::parse(&case.query).unwrap(), &[], 3);
        let first = found.programs.first().map(|p| p.key.as_str());
        if first != Some(case.program.as_str()) || found.lead != case.leads {
            misses += 1;
            println!(
                "miss  {:40} {first:?} lead {} (want {} lead {})",
                case.query, found.lead, case.program, case.leads
            );
        }
    }
    misses
}

/// Each example with each kind of typo in each of its words of 4 or more
/// letters, and the ways students write subjects.
fn typo_cases(examples: &[Case]) -> Vec<Case> {
    let mut cases = Vec::new();
    for example in examples {
        let words: Vec<&str> = example.query.split(' ').collect();
        for (i, word) in words.iter().enumerate() {
            if word.chars().count() < 4 || !word.chars().all(char::is_alphabetic) {
                continue;
            }
            for typo in [Typo::Missing, Typo::Doubled, Typo::Swapped, Typo::Wrong] {
                let mut typed = words.clone();
                let misspelled = with_typo(word, typo);
                typed[i] = &misspelled;
                cases.push(Case {
                    query: typed.join(" "),
                    number: example.number.clone(),
                    title: example.title.clone(),
                });
            }
        }
    }
    let named = [
        ("theatrre 100", "100", "Experiencing Theatre"),
        ("phsyics 103", "103", "General Physics"),
        ("cs 300", "300", "Programming II"),
        ("comp sci 300", "300", "Programming II"),
        ("compsci 300", "300", "Programming II"),
        ("comp sci300", "300", "Programming II"),
        ("chem 103", "103", "General Chemistry I"),
        ("chemistry 103", "103", "General Chemistry I"),
        ("psych 202", "202", "Introduction to Psychology"),
        ("psychology 202", "202", "Introduction to Psychology"),
        ("econ 101", "101", "Principles of Microeconomics"),
        ("stats 301", "301", "Introduction to Statistical Methods"),
    ];
    cases.extend(named.map(|(query, number, title)| Case {
        query: query.to_owned(),
        number: number.to_owned(),
        title: title.to_owned(),
    }));
    cases
}

/// Searches whose course must be first: a course titled exactly as the
/// query comes first, though more popular courses share its words, however
/// long ago it was taught.
const FIRST: [(&str, &str, &str); 4] = [
    ("programming i", "200", "Programming I"),
    ("machine learning", "760", "Machine Learning"),
    (
        "data science programming i",
        "220",
        "Data Science Programming I",
    ),
    // Last graded in 2005; O T M 300 Operations and Supply Chain Management,
    // taught now, follows it.
    ("operations management", "750", "Operations Management"),
];

/// The top `n` courses for `query`, as number and title.
async fn top(db: &Database, query: &str, n: i32) -> Vec<(String, String)> {
    let request = CourseSearchRequest::parse(query, n, "", 0, "", "").unwrap();
    courses::search(db, &request)
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|c| (c.number, c.title))
        .collect()
}

/// The cases whose course is first, and those in the top 3.
/// `show` prints each case whose course isn't first, or isn't in the top 3.
async fn score(db: &Database, cases: &[Case], show: Show) -> (usize, usize) {
    let (mut first, mut top3) = (0, 0);
    for case in cases {
        let found = top(db, &case.query, 3).await;
        let rank = found
            .iter()
            .position(|(number, title)| *number == case.number && *title == case.title);
        first += usize::from(rank == Some(0));
        top3 += usize::from(rank.is_some());
        let missed = match show {
            Show::NotFirst => rank != Some(0),
            Show::NotTop3 => rank.is_none(),
        };
        if missed {
            println!("miss  {:40} {:?}", case.query, found.first());
        }
    }
    (first, top3)
}

/// Which cases [`score`] prints.
#[derive(Clone, Copy)]
enum Show {
    NotFirst,
    NotTop3,
}

#[allow(clippy::cast_precision_loss)] // Counts in the hundreds.
fn share(n: usize, of: usize) -> f64 {
    n as f64 / of as f64
}

#[tokio::test]
#[ignore = "needs a course-db release in MADGRADES_BUDGET_DB; CI's Budget job runs it"]
async fn finds_the_course_despite_a_typo() {
    let path = std::env::var("MADGRADES_BUDGET_DB")
        .expect("MADGRADES_BUDGET_DB names a course-db release to search");
    // The server redacts a release's small grade reports before it serves it;
    // so does this, in place.
    crate::data::redact::redact(std::path::Path::new(&path))
        .await
        .unwrap();
    let db = Database::open(&path, "typos").await.unwrap();
    let (examples, _) = rows();
    let typos = typo_cases(&examples);

    let start = Instant::now();
    let (first, top3) = score(&db, &examples, Show::NotFirst).await;
    let exact_time = start.elapsed() / u32::try_from(examples.len()).unwrap();
    println!(
        "examples as typed: {first} of {} first, {top3} in the top 3; {exact_time:?} a search",
        examples.len()
    );
    let start = Instant::now();
    let (first, top3) = score(&db, &typos, Show::NotTop3).await;
    let typo_time = start.elapsed() / u32::try_from(typos.len()).unwrap();
    println!(
        "with typos: {first} of {} first ({:.1}%), {top3} in the top 3 ({:.1}%); {typo_time:?} a search",
        typos.len(),
        100.0 * share(first, typos.len()),
        100.0 * share(top3, typos.len()),
    );
    let exact = top(&db, "theatre 100", 5).await;
    let typo = top(&db, "theatrre 100", 5).await;
    let overlap = exact.iter().filter(|c| typo.contains(c)).count();
    println!("top 5 of \"theatre 100\" and \"theatrre 100\" share {overlap}: {exact:?} {typo:?}");

    assert!(share(top3, typos.len()) >= MIN_PASS_RATE);
    assert_eq!(program_misses(&db).await, 0, "program searches");
    for (query, number, title) in FIRST {
        let found = top(&db, query, 1).await;
        assert_eq!(
            found.first(),
            Some(&(number.to_owned(), title.to_owned())),
            "{query}"
        );
    }
}
