//! The page methods' calls: each explore view in each sort, first and last
//! page, with and without filters, and each kind of search page.

use super::{BUDGET_MS, Call, LIST_COURSES_MS, Rpc, SEARCH_COURSES_MS, call};
use crate::proto::madgrades::v2::{
    ExploreEntity, ExploreSort, SearchPageSort, ShowExplorePageRequest, ShowSearchPageRequest,
};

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
pub(super) fn calls(subject: &str, instructor: &str) -> Vec<Call> {
    let mut calls = explore_calls(subject, instructor);
    calls.extend(search_calls(subject, instructor));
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
