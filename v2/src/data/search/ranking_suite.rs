//! The ranking suite: broad searches students make, on a real course-db
//! release, whose first results must be courses taught lately, and searches
//! that name an old course by its title or its subject and number, which
//! must still find it first. The fixture is too small for them, so it's
//! ignored unless asked for; CI's Budget job runs it on the latest release.

use crate::data::{
    Database,
    queries::{course_summaries, courses},
    search::{CourseSearchRequest, Query, exact_match},
};

/// Searches whose first [`TOP`] courses must all have been taught in the
/// last 3 academic years, each of which, before course search ranked by
/// recency, had a course last taught in 2001 or before in its top 10.
const TAUGHT_LATELY: [&str; 7] = [
    "comp sci",
    "comp sci 300",
    "math",
    "psych",
    "calculus",
    "machine learning",
    "statistics",
];

/// How many of a search's first courses [`TAUGHT_LATELY`] checks.
const TOP: i32 = 10;

/// Searches whose first course is titled as the query, as number and title.
const TITLED: [(&str, &str, &str); 3] = [
    ("machine learning", "760", "Machine Learning"),
    // Last taught in Spring 2000.
    ("using computers", "132", "Using Computers"),
    ("programming i", "200", "Programming I"),
];

/// The first `n` courses of `query`, best first, without the courses a
/// subject and number name, which the search page shows first.
async fn top(db: &Database, query: &str, n: i32) -> Vec<courses::Course> {
    let exact = exact_match(db, &Query::parse(query).unwrap())
        .await
        .unwrap()
        .map_or_else(Vec::new, |exact| exact.course_ids);
    let request = CourseSearchRequest::parse(query, n, "", 0, "", "").unwrap();
    courses::search_when(db, &request, &courses::WhenOffered::default(), &exact)
        .await
        .unwrap()
        .page
        .items
}

#[tokio::test]
#[ignore = "needs a course-db release in MADGRADES_BUDGET_DB; CI's Budget job runs it"]
async fn ranks_courses_taught_lately_first() {
    let path = std::env::var("MADGRADES_BUDGET_DB")
        .expect("MADGRADES_BUDGET_DB names a course-db release to search");
    // The server redacts a release's small grade reports before it serves it;
    // so does this, in place.
    crate::data::redact::redact(std::path::Path::new(&path))
        .await
        .unwrap();
    let db = Database::open(&path, "ranking").await.unwrap();

    let mut old = Vec::new();
    for query in TAUGHT_LATELY {
        let found = top(&db, query, TOP).await;
        let summaries = course_summaries::batch_get(&db, found.iter().map(|c| c.id.as_str()))
            .await
            .unwrap();
        println!("{query:?}");
        for course in &found {
            let summary = summaries.get(&course.id);
            let recent = summary.is_some_and(|s| !s.recent_term_codes.is_empty());
            println!(
                "  {} {} {}: {:.0} students a year, last term {}",
                course.subjects.join("/"),
                course.number,
                course.title,
                summary.map_or(0.0, |s| s.recent_graded_per_year),
                summary.map_or(0, |s| s.last_term_code),
            );
            if !recent {
                old.push(format!("{query:?}: {} {}", course.number, course.title));
            }
        }
    }
    assert!(old.is_empty(), "courses not taught lately: {old:#?}");

    for (query, number, title) in TITLED {
        let found = top(&db, query, 1).await;
        let first = found.first().map(|c| (c.number.as_str(), c.title.as_str()));
        assert_eq!(first, Some((number, title)), "{query}");
    }

    // A subject and number names its course however old.
    let exact = exact_match(&db, &Query::parse("comp sci 132").unwrap())
        .await
        .unwrap()
        .unwrap();
    let named = courses::batch_get(&db, &exact.course_ids).await.unwrap();
    assert_eq!(
        named.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(),
        ["Using Computers"]
    );

    // A release that indexes descriptions finds a course by what it
    // teaches, after the courses titled with the words.
    if db.vocabularies().described() {
        let found = top(&db, "machine learning", 30).await;
        let place = |number: &str| found.iter().position(|c| c.number == number);
        let (titled, described) = (place("760"), place("540"));
        assert!(
            described.is_some() && titled < described,
            "\"machine learning\": 760 at {titled:?}, 540 at {described:?}"
        );
    }
}
