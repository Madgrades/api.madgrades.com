//! The page methods' calls: each explore view in each sort, first and last
//! page, with and without filters, and each kind of search page.

use super::{BUDGET_MS, Call, LIST_COURSES_MS, Rpc, SEARCH_COURSES_MS, call};
use crate::proto::madgrades::v2::{
    ExploreEntity, ExploreSort, SearchPageSort, ShowExplorePageRequest, ShowSearchPageRequest,
    SuggestRequest,
};

/// What people search for most: a title word, a course's code, a subject's
/// abbreviation and an instructor's name. Each search page makes these calls
/// with nothing cached.
const TYPICAL_SEARCHES: [&str; 4] = ["calculus", "comp sci 300", "psych", "hobbes"];

/// The budget of a typical search's page and suggestions, about 1.5 times
/// the slowest's time on a runner: "comp sci 300", which ranks the 2,800
/// courses that match some of its words with BM25 to fill the page after
/// the one course that matches all of them. The others take 2 to 4 ms.
const TYPICAL_SEARCH_MS: f64 = 15.0;

/// Each explore view, its name, and its last pages on 2026-12-08's release
/// with the default minimums and without them.
const VIEWS: [(ExploreEntity, &str, i32, i32); 3] = [
    (ExploreEntity::Courses, "courses", 61, 955),
    (ExploreEntity::Instructors, "instructors", 192, 2137),
    (ExploreEntity::Subjects, "subjects", 14, 15),
];

/// A search page is a SearchCourses or, without words, a ListCourses call
/// and a few small reads, so it has that method's budget; so does a filtered
/// explore page, which reads the filters' subquery as ListCourses does,
/// until #216.
pub(super) fn calls(subject: &str, instructor: &str, designation: &str) -> Vec<Call> {
    let mut calls = explore_calls(subject, instructor);
    calls.extend(search_calls(subject, instructor));
    calls.extend(designation_calls(designation));
    calls.extend(typical_calls());
    calls
}

fn explore_calls(subject: &str, instructor: &str) -> Vec<Call> {
    let mut calls = Vec::new();
    for (entity, label, last, last_unfiltered) in VIEWS {
        for (sort, sort_label) in [
            (ExploreSort::Unspecified, "graded"),
            (ExploreSort::Gpa, "gpa"),
            (ExploreSort::AverageGraded, "average_graded"),
        ] {
            for (page, page_label) in [(1, "first"), (last, "last")] {
                calls.push(call(
                    &format!("ShowExplorePage {label} {sort_label} {page_label}"),
                    BUDGET_MS,
                    Rpc::ShowExplorePage(ShowExplorePageRequest {
                        entity: entity.into(),
                        sort: sort.into(),
                        page,
                        ..ShowExplorePageRequest::default()
                    }),
                ));
            }
        }
        calls.push(call(
            &format!("ShowExplorePage {label}, no minimums, last"),
            BUDGET_MS,
            Rpc::ShowExplorePage(ShowExplorePageRequest {
                entity: entity.into(),
                min_graded: Some(0),
                min_average_graded: Some(0),
                page: last_unfiltered,
                ..ShowExplorePageRequest::default()
            }),
        ));
    }
    for (entity, label) in [
        (ExploreEntity::Courses, "courses"),
        (ExploreEntity::Instructors, "instructors"),
    ] {
        calls.push(call(
            &format!("ShowExplorePage {label}, largest subject"),
            LIST_COURSES_MS,
            Rpc::ShowExplorePage(ShowExplorePageRequest {
                entity: entity.into(),
                subjects: vec![subject.to_owned()],
                ..ShowExplorePageRequest::default()
            }),
        ));
        calls.push(call(
            &format!("ShowExplorePage {label}, busiest instructor"),
            BUDGET_MS,
            Rpc::ShowExplorePage(ShowExplorePageRequest {
                entity: entity.into(),
                instructors: vec![instructor.to_owned()],
                ..ShowExplorePageRequest::default()
            }),
        ));
    }
    calls
}

fn search_calls(subject: &str, instructor: &str) -> Vec<Call> {
    let search = |label: &str, budget: f64, request: ShowSearchPageRequest| {
        call(
            &format!("ShowSearchPage {label}"),
            budget,
            Rpc::ShowSearchPage(request),
        )
    };
    vec![
        search(
            "\"intro\"",
            SEARCH_COURSES_MS,
            ShowSearchPageRequest {
                query: "intro".to_owned(),
                ..ShowSearchPageRequest::default()
            },
        ),
        search(
            "\"theatrre 100\"",
            SEARCH_COURSES_MS,
            ShowSearchPageRequest {
                query: "theatrre 100".to_owned(),
                ..ShowSearchPageRequest::default()
            },
        ),
        search(
            "\"intro\", largest subject",
            SEARCH_COURSES_MS,
            ShowSearchPageRequest {
                query: "intro".to_owned(),
                subjects: vec![subject.to_owned()],
                ..ShowSearchPageRequest::default()
            },
        ),
        search(
            "\"comp sci\", busiest instructor",
            SEARCH_COURSES_MS,
            ShowSearchPageRequest {
                query: "comp sci".to_owned(),
                instructors: vec![instructor.to_owned()],
                ..ShowSearchPageRequest::default()
            },
        ),
        search(
            "\"intro\", last page",
            BUDGET_MS,
            ShowSearchPageRequest {
                query: "intro".to_owned(),
                page: 120,
                ..ShowSearchPageRequest::default()
            },
        ),
        // On a release with descriptions, its page is in the description
        // tier, which ranks every match it has.
        search(
            "\"the\", a page of descriptions",
            SEARCH_COURSES_MS,
            ShowSearchPageRequest {
                query: "the".to_owned(),
                page: 120,
                ..ShowSearchPageRequest::default()
            },
        ),
        search(
            "no words, by number",
            LIST_COURSES_MS,
            ShowSearchPageRequest {
                sort: SearchPageSort::Number.into(),
                ..ShowSearchPageRequest::default()
            },
        ),
        search(
            "no words, largest subject",
            SEARCH_COURSES_MS,
            ShowSearchPageRequest {
                subjects: vec![subject.to_owned()],
                ..ShowSearchPageRequest::default()
            },
        ),
    ]
}

/// The search page filtered by the Guide course designation with the most
/// courses, which binds the most course IDs, with and without words, and a
/// suggestion that names designations.
fn designation_calls(designation: &str) -> Vec<Call> {
    let designated = |query: &str| ShowSearchPageRequest {
        query: query.to_owned(),
        designations: vec![designation.to_owned()],
        ..ShowSearchPageRequest::default()
    };
    vec![
        call(
            "ShowSearchPage no words, largest designation",
            LIST_COURSES_MS,
            Rpc::ShowSearchPage(designated("")),
        ),
        call(
            "ShowSearchPage \"intro\", largest designation",
            SEARCH_COURSES_MS,
            Rpc::ShowSearchPage(designated("intro")),
        ),
        call(
            "Suggest \"gen ed social\"",
            TYPICAL_SEARCH_MS,
            Rpc::Suggest(SuggestRequest {
                query: "gen ed social".to_owned(),
                limit: 0,
                ..SuggestRequest::default()
            }),
        ),
    ]
}

fn typical_calls() -> Vec<Call> {
    TYPICAL_SEARCHES
        .into_iter()
        .flat_map(|query| {
            [
                call(
                    &format!("ShowSearchPage {query:?}"),
                    TYPICAL_SEARCH_MS,
                    Rpc::ShowSearchPage(ShowSearchPageRequest {
                        query: query.to_owned(),
                        ..ShowSearchPageRequest::default()
                    }),
                ),
                call(
                    &format!("Suggest {query:?}"),
                    TYPICAL_SEARCH_MS,
                    Rpc::Suggest(SuggestRequest {
                        query: query.to_owned(),
                        limit: 0,
                        ..SuggestRequest::default()
                    }),
                ),
            ]
        })
        .collect()
}
